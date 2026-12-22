//! Native 64-bit Windows VST3/VST2 worker server (`prism-vst-bridge.exe`).
//!
//! Spawned automatically by Linux PrismDAW inside standalone GE-Proton / Wine 11.
//! Each incoming TCP connection gets its own dedicated Windows thread that owns one
//! `NativeVstPlugin` from `load_with_mode` through lock-free parallel `process` until `drop`.

#[cfg(target_os = "windows")]
mod server {
    use prism_vst3::proton_bridge::{
        OP_CLOSE, OP_CLOSE_EDITOR, OP_GET_STATE, OP_LOAD, OP_OPEN_EDITOR, OP_PING, OP_POLL_EDITOR,
        OP_PROCESS, OP_SET_STATE, read_bytes, read_f32, read_f64, read_i32, read_u8, read_u32,
        read_u64, write_bytes, write_u8, write_u32, write_u64,
    };
    use prism_vst3::{MidiNoteEvent, NativeVstEditorWindow, NativeVstPlugin, VstEditorHandle};
    use std::collections::HashMap;
    use std::io::{self, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::sync::mpsc::{self, RecvTimeoutError, Sender};
    use std::time::Duration;

    /// All plugin lifecycle operations (`load`, `set_state`, `drop`) execute on the single main
    /// Windows thread (matching JUCE's MessageManager & COM STA expectations, identical to
    /// native Windows PrismDAW!), while `process()` executes 100% lock-free in parallel on
    /// per-track worker threads!
    enum MainCmd {
        Load {
            path: String,
            sr: f64,
            max_block: usize,
            offline: bool,
            reply: Sender<anyhow::Result<(u64, NativeVstPlugin)>>,
        },
        SetState {
            plugin: NativeVstPlugin,
            state: Vec<u8>,
            reply: Sender<(NativeVstPlugin, anyhow::Result<()>)>,
        },
        OpenEditor {
            instance_id: u64,
            title: String,
            reply: Sender<anyhow::Result<()>>,
        },
        CloseEditor {
            instance_id: u64,
            reply: Sender<()>,
        },
        PollEditor {
            instance_id: u64,
            reply: Sender<bool>,
        },
        GetState {
            instance_id: u64,
            reply: Sender<anyhow::Result<Vec<u8>>>,
        },
        DropPlugin {
            instance_id: u64,
            plugin: NativeVstPlugin,
            reply: Sender<()>,
        },
    }

    fn pump_win32_messages() {
        #[repr(C)]
        struct WinMsg {
            hwnd: *mut std::ffi::c_void,
            message: u32,
            wparam: usize,
            lparam: isize,
            time: u32,
            pt_x: i32,
            pt_y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn PeekMessageW(
                msg: *mut WinMsg,
                hwnd: *mut std::ffi::c_void,
                min: u32,
                max: u32,
                remove: u32,
            ) -> i32;
            fn TranslateMessage(msg: *const WinMsg) -> i32;
            fn DispatchMessageW(msg: *const WinMsg) -> isize;
        }
        unsafe {
            let mut msg: WinMsg = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, 1) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn handle_client(mut stream: TcpStream, main_tx: Sender<MainCmd>) {
        let _ = stream.set_nodelay(true);
        let mut instance_id: u64 = 0;
        let mut plugin: Option<NativeVstPlugin> = None;
        let mut out_l: Vec<f32> = Vec::new();
        let mut out_r: Vec<f32> = Vec::new();
        let mut tx_buf: Vec<u8> = Vec::new();
        let mut events: Vec<MidiNoteEvent> = Vec::with_capacity(64);

        loop {
            let Ok(op) = read_u8(&mut stream) else {
                break;
            };
            match op {
                OP_PING => {
                    let _ = write_u8(&mut stream, OP_PING);
                    break;
                }
                OP_LOAD => {
                    let Ok(sr) = read_f64(&mut stream) else { break };
                    let Ok(max_block) = read_u32(&mut stream) else { break };
                    let Ok(offline_u8) = read_u8(&mut stream) else { break };
                    let Ok(path_bytes) = read_bytes(&mut stream, 32 * 1024) else {
                        break;
                    };
                    let path_str = String::from_utf8_lossy(&path_bytes).to_string();
                    let (rtx, rrx) = mpsc::channel();
                    if main_tx
                        .send(MainCmd::Load {
                            path: path_str,
                            sr,
                            max_block: max_block as usize,
                            offline: offline_u8 != 0,
                            reply: rtx,
                        })
                        .is_err()
                    {
                        break;
                    }
                    let Ok(res) = rrx.recv() else { break };
                    match res {
                        Ok((id, p)) => {
                            instance_id = id;
                            let name = p.name().to_string();
                            plugin = Some(p);
                            let mut resp = Vec::with_capacity(16 + name.len());
                            let _ = write_u8(&mut resp, 0);
                            let _ = write_u64(&mut resp, id);
                            let _ = write_bytes(&mut resp, name.as_bytes());
                            if stream.write_all(&resp).is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            let msg = format!("{e:#}");
                            let mut resp = Vec::with_capacity(8 + msg.len());
                            let _ = write_u8(&mut resp, 1);
                            let _ = write_bytes(&mut resp, msg.as_bytes());
                            let _ = stream.write_all(&resp);
                            break;
                        }
                    }
                }
                OP_SET_STATE => {
                    let Ok(state) = read_bytes(&mut stream, 64 * 1024 * 1024) else {
                        break;
                    };
                    let res = if let Some(p) = plugin.take() {
                        let (rtx, rrx) = mpsc::channel();
                        if main_tx
                            .send(MainCmd::SetState {
                                plugin: p,
                                state,
                                reply: rtx,
                            })
                            .is_err()
                        {
                            break;
                        }
                        let Ok((p_back, r)) = rrx.recv() else { break };
                        plugin = Some(p_back);
                        r
                    } else {
                        Err(anyhow::anyhow!("No plugin loaded"))
                    };
                    let mut resp = Vec::new();
                    match res {
                        Ok(()) => {
                            let _ = write_u8(&mut resp, 0);
                            let _ = write_bytes(&mut resp, &[]);
                        }
                        Err(e) => {
                            let msg = format!("{e:#}");
                            let _ = write_u8(&mut resp, 1);
                            let _ = write_bytes(&mut resp, msg.as_bytes());
                        }
                    }
                    if stream.write_all(&resp).is_err() {
                        break;
                    }
                }
                OP_PROCESS => {
                    let Ok(frames_u32) = read_u32(&mut stream) else {
                        break;
                    };
                    let Ok(bpm) = read_f64(&mut stream) else { break };
                    let Ok(ts_num) = read_u8(&mut stream) else { break };
                    let Ok(ts_den) = read_u8(&mut stream) else { break };
                    let Ok(num_evs) = read_u32(&mut stream) else { break };
                    events.clear();
                    let mut bad = false;
                    for _ in 0..num_evs {
                        let (Ok(off), Ok(kind), Ok(pitch), Ok(vel)) = (
                            read_i32(&mut stream),
                            read_u8(&mut stream),
                            read_u8(&mut stream),
                            read_f32(&mut stream),
                        ) else {
                            bad = true;
                            break;
                        };
                        events.push(if kind != 0 {
                            MidiNoteEvent::note_on(off, pitch, vel)
                        } else {
                            MidiNoteEvent::note_off(off, pitch)
                        });
                    }
                    if bad {
                        break;
                    }

                    let frames = (frames_u32 as usize).min(16384);
                    if out_l.len() < frames {
                        out_l.resize(frames, 0.0);
                        out_r.resize(frames, 0.0);
                    }
                    out_l[..frames].fill(0.0);
                    out_r[..frames].fill(0.0);

                    if let Some(p) = plugin.as_mut() {
                        p.set_bpm(bpm);
                        p.set_time_sig(ts_num, ts_den);
                        p.process(&events, &mut out_l[..frames], &mut out_r[..frames]);
                    }

                    tx_buf.clear();
                    tx_buf.reserve(4 + frames * 8);
                    let _ = write_u32(&mut tx_buf, frames as u32);
                    for &s in &out_l[..frames] {
                        tx_buf.extend_from_slice(&s.to_le_bytes());
                    }
                    for &s in &out_r[..frames] {
                        tx_buf.extend_from_slice(&s.to_le_bytes());
                    }
                    if stream.write_all(&tx_buf).is_err() {
                        break;
                    }
                }
                OP_OPEN_EDITOR => {
                    let Ok(id) = read_u64(&mut stream) else { break };
                    let Ok(title_b) = read_bytes(&mut stream, 4096) else { break };
                    let title = String::from_utf8_lossy(&title_b).to_string();
                    let (rtx, rrx) = mpsc::channel();
                    if main_tx
                        .send(MainCmd::OpenEditor {
                            instance_id: id,
                            title,
                            reply: rtx,
                        })
                        .is_err()
                    {
                        break;
                    }
                    let Ok(res) = rrx.recv() else { break };
                    let mut resp = Vec::new();
                    match res {
                        Ok(()) => {
                            let _ = write_u8(&mut resp, 0);
                            let _ = write_bytes(&mut resp, &[]);
                        }
                        Err(e) => {
                            let msg = format!("{e:#}");
                            let _ = write_u8(&mut resp, 1);
                            let _ = write_bytes(&mut resp, msg.as_bytes());
                        }
                    }
                    let _ = stream.write_all(&resp);
                    break;
                }
                OP_CLOSE_EDITOR => {
                    let Ok(id) = read_u64(&mut stream) else { break };
                    let (rtx, rrx) = mpsc::channel();
                    if main_tx
                        .send(MainCmd::CloseEditor {
                            instance_id: id,
                            reply: rtx,
                        })
                        .is_ok()
                    {
                        let _ = rrx.recv();
                    }
                    let _ = write_u8(&mut stream, 0);
                    break;
                }
                OP_POLL_EDITOR => {
                    let Ok(id) = read_u64(&mut stream) else { break };
                    let (rtx, rrx) = mpsc::channel();
                    let open = if main_tx
                        .send(MainCmd::PollEditor {
                            instance_id: id,
                            reply: rtx,
                        })
                        .is_ok()
                    {
                        rrx.recv().unwrap_or(false)
                    } else {
                        false
                    };
                    let _ = write_u8(&mut stream, if open { 1 } else { 0 });
                    break;
                }
                OP_GET_STATE => {
                    let Ok(id) = read_u64(&mut stream) else { break };
                    let (rtx, rrx) = mpsc::channel();
                    if main_tx
                        .send(MainCmd::GetState {
                            instance_id: id,
                            reply: rtx,
                        })
                        .is_err()
                    {
                        break;
                    }
                    let Ok(res) = rrx.recv() else { break };
                    let mut resp = Vec::new();
                    match res {
                        Ok(bytes) => {
                            let _ = write_u8(&mut resp, 0);
                            let _ = write_bytes(&mut resp, &bytes);
                        }
                        Err(e) => {
                            let msg = format!("{e:#}");
                            let _ = write_u8(&mut resp, 1);
                            let _ = write_bytes(&mut resp, msg.as_bytes());
                        }
                    }
                    let _ = stream.write_all(&resp);
                    break;
                }
                OP_CLOSE => {
                    if let Some(p) = plugin.take() {
                        let (rtx, rrx) = mpsc::channel();
                        if main_tx
                            .send(MainCmd::DropPlugin {
                                instance_id,
                                plugin: p,
                                reply: rtx,
                            })
                            .is_ok()
                        {
                            let _ = rrx.recv();
                        }
                    }
                    let _ = write_u8(&mut stream, OP_CLOSE);
                    let _ = stream.flush();
                    break;
                }
                _ => break,
            }
        }

        // Fallback drop if client disconnected abruptly without OP_CLOSE
        if let Some(p) = plugin.take() {
            let (rtx, _rrx) = mpsc::channel();
            let _ = main_tx.send(MainCmd::DropPlugin {
                instance_id,
                plugin: p,
                reply: rtx,
            });
        }
    }

    pub fn run() {
        let args: Vec<String> = std::env::args().collect();
        let mut ready_file: Option<String> = None;
        let mut i = 1;
        while i < args.len() {
            if args[i] == "--ready-file" && i + 1 < args.len() {
                ready_file = Some(args[i + 1].clone());
                i += 2;
            } else {
                i += 1;
            }
        }

        // Watchdog thread: exit cleanly the instant parent Linux PrismDAW closes stdin (or exits)
        std::thread::spawn(|| {
            let mut buf = [0u8; 64];
            let mut stdin = io::stdin();
            while let Ok(n) = stdin.read(&mut buf) {
                if n == 0 {
                    break;
                }
            }
            std::process::exit(0);
        });

        let listener = TcpListener::bind("127.0.0.1:0")
            .expect("prism-vst-bridge failed to bind 127.0.0.1:0");
        let port = listener.local_addr().unwrap().port();

        if let Some(rf) = ready_file {
            let tmp = format!("{rf}.tmp");
            let _ = std::fs::write(&tmp, format!("{port}\n"));
            if std::fs::rename(&tmp, &rf).is_err() {
                let _ = std::fs::write(&rf, format!("{port}\n"));
            }
        } else {
            eprintln!("PRISM_BRIDGE_PORT={port}");
        }

        let (main_tx, main_rx) = mpsc::channel::<MainCmd>();

        // Listener thread accepts incoming per-track connections and hands each a worker thread
        let accept_tx = main_tx.clone();
        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if let Ok(stream) = incoming {
                    let tx = accept_tx.clone();
                    std::thread::spawn(move || handle_client(stream, tx));
                }
            }
        });

        // Main Windows thread owns all plugin creation, state restoration, native editor windows, and teardown!
        let mut next_id: u64 = 1;
        let mut handles: HashMap<u64, VstEditorHandle> = HashMap::new();
        let mut editors: HashMap<u64, NativeVstEditorWindow> = HashMap::new();

        loop {
            let timeout = if editors.is_empty() {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(12)
            };
            match main_rx.recv_timeout(timeout) {
                Ok(cmd) => match cmd {
                    MainCmd::Load {
                        path,
                        sr,
                        max_block,
                        offline,
                        reply,
                    } => {
                        let res = NativeVstPlugin::load_with_mode(
                            Path::new(&path),
                            sr,
                            max_block,
                            offline,
                        )
                        .map(|p| {
                            let id = next_id;
                            next_id += 1;
                            if let Some(h) = p.editor_handle() {
                                handles.insert(id, h);
                            }
                            (id, p)
                        });
                        let _ = reply.send(res);
                    }
                    MainCmd::SetState {
                        mut plugin,
                        state,
                        reply,
                    } => {
                        let res = plugin.set_state(&state);
                        let _ = reply.send((plugin, res));
                    }
                    MainCmd::OpenEditor {
                        instance_id,
                        title,
                        reply,
                    } => {
                        if let Some(win) = editors.get(&instance_id) {
                            win.bring_to_front();
                            let _ = reply.send(Ok(()));
                        } else if let Some(h) = handles.get(&instance_id).cloned() {
                            match NativeVstEditorWindow::open(h, &title) {
                                Ok(win) => {
                                    editors.insert(instance_id, win);
                                    let _ = reply.send(Ok(()));
                                }
                                Err(e) => {
                                    let _ = reply.send(Err(e));
                                }
                            }
                        } else {
                            let _ = reply.send(Err(anyhow::anyhow!(
                                "No editor handle for VST instance {instance_id}"
                            )));
                        }
                    }
                    MainCmd::CloseEditor { instance_id, reply } => {
                        editors.remove(&instance_id);
                        let _ = reply.send(());
                    }
                    MainCmd::PollEditor { instance_id, reply } => {
                        let open = editors.contains_key(&instance_id);
                        let _ = reply.send(open);
                    }
                    MainCmd::GetState { instance_id, reply } => {
                        let res = handles
                            .get(&instance_id)
                            .and_then(|h| h.capture_state())
                            .ok_or_else(|| anyhow::anyhow!("Could not capture plugin state"));
                        let _ = reply.send(res);
                    }
                    MainCmd::DropPlugin {
                        instance_id,
                        plugin,
                        reply,
                    } => {
                        editors.remove(&instance_id);
                        handles.remove(&instance_id);
                        drop(plugin);
                        let _ = reply.send(());
                    }
                },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }

            if !editors.is_empty() {
                pump_win32_messages();
                editors.retain(|_, win| win.poll());
            }
        }
    }
}

fn main() {
    #[cfg(target_os = "windows")]
    server::run();
    #[cfg(not(target_os = "windows"))]
    eprintln!("prism-vst-bridge is a Windows helper binary run inside Proton on Linux.");
}
