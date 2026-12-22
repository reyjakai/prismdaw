//! Built-in Proton VST3/VST2 Bridge (`prism-vst-bridge.exe` wire protocol + Linux host client).
//!
//! Allows native Linux PrismDAW to load and run real 64-bit Windows `.vst3` and `.dll` plugins
//! directly inside a standalone GE-Proton / Wine 11 runtime with ZERO yabridge, ZERO Steam,
//! and 1:1 Windows DSP parity — supporting both pipelined parallel real-time playback and
//! multi-core parallel offline export!

use crate::host::MidiNoteEvent;
use std::io::{self, Read, Write};
use std::path::Path;

pub const OP_LOAD: u8 = 1;
pub const OP_SET_STATE: u8 = 2;
pub const OP_PROCESS: u8 = 3;
pub const OP_CLOSE: u8 = 4;
pub const OP_PING: u8 = 5;
pub const OP_OPEN_EDITOR: u8 = 6;
pub const OP_CLOSE_EDITOR: u8 = 7;
pub const OP_POLL_EDITOR: u8 = 8;
pub const OP_GET_STATE: u8 = 9;

/// Returns `true` when `path` points to a Windows PE VST3/VST2 plugin (`.dll`, single-file `.vst3`,
/// or a `.vst3` bundle with `Contents/x86_64-win` and no `Contents/x86_64-linux`).
pub fn is_windows_plugin_path(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "dll" {
        return true;
    }
    if ext == "vst3" {
        if path.is_file() {
            return true;
        }
        if path.is_dir() {
            let has_linux = path.join("Contents").join("x86_64-linux").is_dir();
            let has_win = path.join("Contents").join("x86_64-win").is_dir();
            return has_win && !has_linux;
        }
    }
    false
}

/// Convert a Linux filesystem path inside a Wine/Proton `drive_c` (or arbitrary Linux path) into a
/// Windows path that `prism-vst-bridge.exe` can pass directly to `LoadLibraryW`.
pub fn linux_path_to_wine_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    // Already looks like a Windows drive path (`C:\...`)
    if s.len() >= 3 && s.as_bytes()[1] == b':' && (s.as_bytes()[2] == b'\\' || s.as_bytes()[2] == b'/') {
        return s.replace('/', "\\");
    }
    if let Some(idx) = s.find("/drive_c/") {
        let rest = &s[idx + "/drive_c/".len()..];
        return format!("C:\\{}", rest.replace('/', "\\"));
    }
    format!("Z:{}", s.replace('/', "\\"))
}

// =================================================================================================
// Little-endian wire framing helpers (shared by server & client)
// =================================================================================================

#[inline]
pub fn write_u8(w: &mut impl Write, v: u8) -> io::Result<()> {
    w.write_all(&[v])
}

#[inline]
pub fn write_u32(w: &mut impl Write, v: u32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

#[inline]
pub fn write_u64(w: &mut impl Write, v: u64) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

#[inline]
pub fn write_i32(w: &mut impl Write, v: i32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

#[inline]
pub fn write_f32(w: &mut impl Write, v: f32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

#[inline]
pub fn write_f64(w: &mut impl Write, v: f64) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

#[inline]
pub fn read_u8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

#[inline]
pub fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

#[inline]
pub fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

#[inline]
pub fn read_i32(r: &mut impl Read) -> io::Result<i32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(i32::from_le_bytes(b))
}

#[inline]
pub fn read_f32(r: &mut impl Read) -> io::Result<f32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(f32::from_le_bytes(b))
}

#[inline]
pub fn read_f64(r: &mut impl Read) -> io::Result<f64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(f64::from_le_bytes(b))
}

pub fn write_bytes(w: &mut impl Write, data: &[u8]) -> io::Result<()> {
    write_u32(w, data.len() as u32)?;
    w.write_all(data)
}

pub fn read_bytes(r: &mut impl Read, max_len: usize) -> io::Result<Vec<u8>> {
    let len = read_u32(r)? as usize;
    if len > max_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Proton bridge payload too large: {len} > {max_len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

pub fn encode_process_request(
    buf: &mut Vec<u8>,
    frames: usize,
    bpm: f64,
    ts_num: u8,
    ts_den: u8,
    events: &[MidiNoteEvent],
) {
    buf.clear();
    buf.reserve(1 + 4 + 8 + 2 + 4 + events.len() * 10);
    buf.push(OP_PROCESS);
    buf.extend_from_slice(&(frames as u32).to_le_bytes());
    buf.extend_from_slice(&bpm.to_le_bytes());
    buf.push(ts_num);
    buf.push(ts_den);
    buf.extend_from_slice(&(events.len() as u32).to_le_bytes());
    for ev in events {
        buf.extend_from_slice(&ev.sample_offset.to_le_bytes());
        buf.push(if ev.is_note_on { 1 } else { 0 });
        buf.push(ev.pitch);
        buf.extend_from_slice(&ev.velocity.to_le_bytes());
    }
}

// =================================================================================================
// Linux Client + Auto-Managed Standalone Proton Bridge Daemon
// =================================================================================================

#[cfg(target_os = "linux")]
mod linux_client {
    use super::*;
    use anyhow::{Context, Result, anyhow};
    use std::net::TcpStream;
    use std::path::PathBuf;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    struct BridgeDaemon {
        port: u16,
        _child: Child,
        /// Held open until PrismDAW exits; EOF tells `prism-vst-bridge.exe` to shut down cleanly!
        _stdin_guard: ChildStdin,
    }

    static DAEMON: OnceLock<Mutex<Option<BridgeDaemon>>> = OnceLock::new();

    fn find_proton_files_dir() -> Option<PathBuf> {
        if let Ok(env_dir) = std::env::var("PRISM_PROTON_DIR") {
            let p = PathBuf::from(env_dir);
            if p.join("bin/wine").is_file() {
                return Some(p);
            }
            if p.join("files/bin/wine").is_file() {
                return Some(p.join("files"));
            }
        }

        let home = PathBuf::from(std::env::var("HOME").ok()?);
        let search_roots = [
            home.join(".local/share/prism-proton"),
            home.join(".steam/root/compatibilitytools.d"),
            home.join(".local/share/Steam/compatibilitytools.d"),
            home.join(".local/share/Steam/steamapps/common"),
        ];

        let mut candidates: Vec<PathBuf> = Vec::new();
        for root in search_roots {
            if let Ok(entries) = std::fs::read_dir(root) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.join("files/bin/wine").is_file() {
                        candidates.push(p.join("files"));
                    } else if p.join("dist/bin/wine").is_file() {
                        candidates.push(p.join("dist"));
                    }
                }
            }
        }
        // Prefer GE-Proton newest version alphabetically (e.g. GE-Proton11-16 > GE-Proton10-x)
        candidates.sort();
        candidates.reverse();
        candidates.into_iter().next()
    }

    fn find_proton_prefix() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("PRISM_PROTON_PREFIX") {
            return Some(PathBuf::from(p));
        }
        let home = PathBuf::from(std::env::var("HOME").ok()?);
        let pfx = home.join(".local/share/prism-proton/pfx");
        if pfx.join("drive_c").is_dir() {
            return Some(pfx);
        }
        let wine_pfx = home.join(".wine");
        if wine_pfx.join("drive_c").is_dir() {
            return Some(wine_pfx);
        }
        Some(pfx)
    }

    fn find_bridge_exe() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("PRISM_VST_BRIDGE_EXE") {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            candidates.push(dir.join("prism-vst-bridge.exe"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("prism-vst-bridge.exe"));
            }
        }
        candidates.push(PathBuf::from("target/prism-vst-bridge.exe"));
        candidates.push(PathBuf::from("target/release/prism-vst-bridge.exe"));
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            candidates.push(h.join(".local/share/prism-proton/prism-vst-bridge.exe"));
        }
        candidates.into_iter().find(|p| p.is_file())
    }

    fn ensure_vkd3d_in_prefix(proton_files: &Path, pfx: &Path) {
        let sys32 = pfx.join("drive_c/windows/system32");
        if !sys32.is_dir() {
            return;
        }
        let vkd3d_dir = proton_files.join("lib/vkd3d/x86_64-windows");
        if let Ok(entries) = std::fs::read_dir(&vkd3d_dir) {
            for entry in entries.flatten() {
                let src = entry.path();
                if src.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"))
                    && let Some(fname) = src.file_name()
                {
                    let dst = sys32.join(fname);
                    if !dst.exists() {
                        let _ = std::fs::copy(&src, &dst);
                    }
                }
            }
        }
    }

    fn ping_bridge(port: u16) -> bool {
        let Ok(mut s) = TcpStream::connect_timeout(
            &format!("127.0.0.1:{port}").parse().unwrap(),
            Duration::from_millis(250),
        ) else {
            return false;
        };
        let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
        if write_u8(&mut s, OP_PING).is_err() {
            return false;
        }
        read_u8(&mut s).is_ok_and(|b| b == OP_PING)
    }

    fn ensure_bridge_port() -> Result<u16> {
        let lock = DAEMON.get_or_init(|| Mutex::new(None));
        let mut guard = lock.lock().map_err(|_| anyhow!("Proton bridge mutex poisoned"))?;
        if let Some(d) = guard.as_ref()
            && ping_bridge(d.port)
        {
            return Ok(d.port);
        }

        let proton_files = find_proton_files_dir().ok_or_else(|| {
            anyhow!(
                "No standalone Proton runtime found (expected ~/.local/share/prism-proton/GE-Proton*/files/bin/wine or PRISM_PROTON_DIR)"
            )
        })?;
        let pfx = find_proton_prefix().ok_or_else(|| anyhow!("Could not determine Proton prefix"))?;
        let bridge_exe = find_bridge_exe().ok_or_else(|| {
            anyhow!(
                "prism-vst-bridge.exe not found (expected next to prismdaw, target/prism-vst-bridge.exe, or ~/.local/share/prism-proton/prism-vst-bridge.exe)"
            )
        })?;
        ensure_vkd3d_in_prefix(&proton_files, &pfx);

        let pid = std::process::id();
        let ready_linux = std::env::temp_dir().join(format!("prism_proton_bridge_{pid}.port"));
        let _ = std::fs::remove_file(&ready_linux);
        let ready_win = linux_path_to_wine_path(&ready_linux);
        let bridge_win = linux_path_to_wine_path(&bridge_exe);

        let wine_bin = proton_files.join("bin/wine");
        let ld_path = match std::env::var("LD_LIBRARY_PATH") {
            Ok(prev) if !prev.is_empty() => format!(
                "{}:{}:{}",
                proton_files.join("lib").display(),
                proton_files.join("lib64").display(),
                prev
            ),
            _ => format!(
                "{}:{}",
                proton_files.join("lib").display(),
                proton_files.join("lib64").display()
            ),
        };

        let mut cmd = Command::new(&wine_bin);
        cmd.arg(&bridge_win)
            .arg("--ready-file")
            .arg(&ready_win)
            .env("WINEPREFIX", &pfx)
            .env("WINEDEBUG", "-all")
            .env("LD_LIBRARY_PATH", ld_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if std::env::var("DISPLAY").is_err() {
            cmd.env("DISPLAY", ":0");
        }
        if std::env::var("XAUTHORITY").is_err()
            && let Ok(home) = std::env::var("HOME")
        {
            let xauth = PathBuf::from(home).join(".Xauthority");
            if xauth.exists() {
                cmd.env("XAUTHORITY", xauth);
            }
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn Proton VST bridge via {}", wine_bin.display()))?;
        let stdin_guard = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("Failed to capture stdin of Proton VST bridge"))?;

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut port_opt: Option<u16> = None;
        while Instant::now() < deadline {
            if let Ok(txt) = std::fs::read_to_string(&ready_linux)
                && let Ok(p) = txt.trim().parse::<u16>()
                && p > 0
            {
                port_opt = Some(p);
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(anyhow!(
                    "Proton VST bridge exited prematurely with status {status}"
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = std::fs::remove_file(&ready_linux);

        let port = port_opt.ok_or_else(|| {
            let _ = child.kill();
            anyhow!("Timed out waiting for Proton VST bridge to start")
        })?;

        eprintln!(
            "[PrismDAW] Proton VST bridge ready on 127.0.0.1:{port} ({})",
            proton_files.display()
        );
        *guard = Some(BridgeDaemon {
            port,
            _child: child,
            _stdin_guard: stdin_guard,
        });
        Ok(port)
    }

    /// Native Linux client handle to a real 64-bit Windows VST3/VST2 plugin running inside Proton.
    pub struct ProtonVstPlugin {
        name: String,
        port: u16,
        instance_id: u64,
        alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
        stream: TcpStream,
        bpm: f64,
        ts_num: u8,
        ts_den: u8,
        tx_buf: Vec<u8>,
        rx_buf: Vec<u8>,
        in_flight_frames: Option<usize>,
    }

    impl ProtonVstPlugin {
        pub fn load_with_mode(
            path: &Path,
            sample_rate: f64,
            max_block: usize,
            offline: bool,
        ) -> Result<Self> {
            let port = ensure_bridge_port()?;
            let mut stream = TcpStream::connect(format!("127.0.0.1:{port}"))
                .with_context(|| format!("Failed to connect to Proton VST bridge on port {port}"))?;
            let _ = stream.set_nodelay(true);
            // Large sample-library plugins (EastWest Opus, Kontakt 7) can take >30s on cold Proton load
            let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));

            let win_path = linux_path_to_wine_path(path);
            let mut req = Vec::with_capacity(64 + win_path.len());
            write_u8(&mut req, OP_LOAD)?;
            write_f64(&mut req, sample_rate)?;
            write_u32(&mut req, max_block as u32)?;
            write_u8(&mut req, if offline { 1 } else { 0 })?;
            write_bytes(&mut req, win_path.as_bytes())?;
            stream.write_all(&req)?;

            let status = read_u8(&mut stream)?;
            let instance_id = if status == 0 { read_u64(&mut stream)? } else { 0 };
            let msg_bytes = read_bytes(&mut stream, 1024 * 1024)?;
            let msg = String::from_utf8_lossy(&msg_bytes).to_string();
            if status != 0 {
                return Err(anyhow!("Proton VST load failed for '{}': {}", win_path, msg));
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));

            Ok(Self {
                name: msg,
                port,
                instance_id,
                alive: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
                stream,
                bpm: 120.0,
                ts_num: 4,
                ts_den: 4,
                tx_buf: Vec::with_capacity(512),
                rx_buf: vec![0u8; max_block * 8 + 16],
                in_flight_frames: None,
            })
        }

        pub fn name(&self) -> &str {
            &self.name
        }

        pub fn get_state(&self) -> Result<Vec<u8>> {
            proton_get_state(self.port, self.instance_id)
        }

        pub fn editor_handle(&self) -> Option<crate::editor::VstEditorHandle> {
            Some(crate::editor::VstEditorHandle::Proton {
                port: self.port,
                instance_id: self.instance_id,
                alive: std::sync::Arc::clone(&self.alive),
            })
        }

        pub fn set_bpm(&mut self, bpm: f64) {
            if bpm.is_finite() && bpm >= 20.0 && bpm <= 999.0 {
                self.bpm = bpm;
            }
        }

        pub fn set_time_sig(&mut self, num: u8, den: u8) {
            self.ts_num = num.max(1);
            self.ts_den = den.max(1);
        }

        pub fn set_state(&mut self, state_bytes: &[u8]) -> Result<()> {
            let _ = self.stream.set_read_timeout(Some(Duration::from_secs(120)));
            let mut req = Vec::with_capacity(5 + state_bytes.len());
            write_u8(&mut req, OP_SET_STATE)?;
            write_bytes(&mut req, state_bytes)?;
            self.stream.write_all(&req)?;

            let status = read_u8(&mut self.stream)?;
            let msg_bytes = read_bytes(&mut self.stream, 1024 * 1024)?;
            let _ = self.stream.set_read_timeout(Some(Duration::from_secs(30)));
            if status != 0 {
                return Err(anyhow!(
                    "Proton VST set_state failed: {}",
                    String::from_utf8_lossy(&msg_bytes)
                ));
            }
            Ok(())
        }

        /// Phase 1 of pipelined parallel audio: send `OP_PROCESS` without blocking for the reply,
        /// allowing all Proton VST tracks in the project to render simultaneously across CPU cores!
        pub fn begin_process(&mut self, events: &[MidiNoteEvent], frames: usize) {
            encode_process_request(
                &mut self.tx_buf,
                frames,
                self.bpm,
                self.ts_num,
                self.ts_den,
                events,
            );
            if self.stream.write_all(&self.tx_buf).is_ok() {
                self.in_flight_frames = Some(frames);
            } else {
                self.in_flight_frames = None;
            }
        }

        /// Phase 2 of pipelined parallel audio: read the rendered stereo block back into `(out_l, out_r)`.
        pub fn finish_process(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
            let Some(expected) = self.in_flight_frames.take() else {
                out_l.fill(0.0);
                out_r.fill(0.0);
                return;
            };
            let frames = expected.min(out_l.len()).min(out_r.len());
            let Ok(resp_frames_u32) = read_u32(&mut self.stream) else {
                out_l.fill(0.0);
                out_r.fill(0.0);
                return;
            };
            let resp_frames = resp_frames_u32 as usize;
            let byte_len = resp_frames * 8;
            if self.rx_buf.len() < byte_len {
                self.rx_buf.resize(byte_len, 0);
            }
            if self.stream.read_exact(&mut self.rx_buf[..byte_len]).is_err() {
                out_l.fill(0.0);
                out_r.fill(0.0);
                return;
            }
            let copy_n = frames.min(resp_frames);
            let l_bytes = &self.rx_buf[..resp_frames * 4];
            let r_bytes = &self.rx_buf[resp_frames * 4..byte_len];
            for i in 0..copy_n {
                let off = i * 4;
                out_l[i] = f32::from_le_bytes([
                    l_bytes[off],
                    l_bytes[off + 1],
                    l_bytes[off + 2],
                    l_bytes[off + 3],
                ]);
                out_r[i] = f32::from_le_bytes([
                    r_bytes[off],
                    r_bytes[off + 1],
                    r_bytes[off + 2],
                    r_bytes[off + 3],
                ]);
            }
        }

        pub fn process(&mut self, events: &[MidiNoteEvent], out_l: &mut [f32], out_r: &mut [f32]) {
            let frames = out_l.len().min(out_r.len());
            if frames == 0 {
                return;
            }
            self.begin_process(events, frames);
            self.finish_process(&mut out_l[..frames], &mut out_r[..frames]);
        }
    }

    impl Drop for ProtonVstPlugin {
        fn drop(&mut self) {
            self.alive
                .store(false, std::sync::atomic::Ordering::Release);
            let _ = self.stream.set_read_timeout(Some(Duration::from_secs(5)));
            if write_u8(&mut self.stream, OP_CLOSE).is_ok() {
                let _ = self.stream.flush();
                let _ = read_u8(&mut self.stream);
            }
        }
    }

    pub fn proton_open_editor(port: u16, instance_id: u64, title: &str) -> Result<()> {
        let mut s = TcpStream::connect(format!("127.0.0.1:{port}"))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
        let mut req = Vec::with_capacity(32 + title.len());
        write_u8(&mut req, OP_OPEN_EDITOR)?;
        write_u64(&mut req, instance_id)?;
        write_bytes(&mut req, title.as_bytes())?;
        s.write_all(&req)?;
        let st = read_u8(&mut s)?;
        let msg = read_bytes(&mut s, 64 * 1024)?;
        if st != 0 {
            return Err(anyhow!(
                "Proton open editor failed: {}",
                String::from_utf8_lossy(&msg)
            ));
        }
        Ok(())
    }

    pub fn proton_close_editor(port: u16, instance_id: u64) -> Result<()> {
        let mut s = TcpStream::connect(format!("127.0.0.1:{port}"))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let mut req = Vec::with_capacity(16);
        write_u8(&mut req, OP_CLOSE_EDITOR)?;
        write_u64(&mut req, instance_id)?;
        s.write_all(&req)?;
        let _ = read_u8(&mut s)?;
        Ok(())
    }

    pub fn proton_poll_editor(port: u16, instance_id: u64) -> Result<bool> {
        let mut s = TcpStream::connect(format!("127.0.0.1:{port}"))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let mut req = Vec::with_capacity(16);
        write_u8(&mut req, OP_POLL_EDITOR)?;
        write_u64(&mut req, instance_id)?;
        s.write_all(&req)?;
        Ok(read_u8(&mut s)? != 0)
    }

    pub fn proton_get_state(port: u16, instance_id: u64) -> Result<Vec<u8>> {
        let mut s = TcpStream::connect(format!("127.0.0.1:{port}"))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
        let mut req = Vec::with_capacity(16);
        write_u8(&mut req, OP_GET_STATE)?;
        write_u64(&mut req, instance_id)?;
        s.write_all(&req)?;
        let st = read_u8(&mut s)?;
        let data = read_bytes(&mut s, 64 * 1024 * 1024)?;
        if st != 0 {
            return Err(anyhow!(
                "Proton get_state failed: {}",
                String::from_utf8_lossy(&data)
            ));
        }
        Ok(data)
    }
}

#[cfg(target_os = "linux")]
pub use linux_client::{
    ProtonVstPlugin, proton_close_editor, proton_get_state, proton_open_editor, proton_poll_editor,
};
