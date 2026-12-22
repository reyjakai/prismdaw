use crate::host::MidiNoteEvent;
use anyhow::{Context, Result, anyhow};
use libloading::{Library, Symbol};
use std::cell::{Cell, UnsafeCell};
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const VST_MAGIC: i32 = 0x5673_7450; // 'VstP'

// Standard VST2 dispatcher opcodes
const EFF_OPEN: i32 = 0;
const EFF_CLOSE: i32 = 1;
const EFF_SET_SAMPLE_RATE: i32 = 10;
const EFF_SET_BLOCK_SIZE: i32 = 11;
const EFF_MAINS_CHANGED: i32 = 12;
const EFF_GET_CHUNK: i32 = 23;
const EFF_SET_CHUNK: i32 = 24;
const EFF_PROCESS_EVENTS: i32 = 25;
const EFF_START_PROCESS: i32 = 71;
const EFF_STOP_PROCESS: i32 = 72;

// Standard VST2 audioMaster opcodes
const AUDIO_MASTER_VERSION: i32 = 1;
const AUDIO_MASTER_CURRENT_ID: i32 = 2;
const AUDIO_MASTER_GET_TIME: i32 = 7;
const AUDIO_MASTER_GET_SAMPLE_RATE: i32 = 16;
const AUDIO_MASTER_GET_BLOCK_SIZE: i32 = 17;
const AUDIO_MASTER_GET_CURRENT_PROCESS_LEVEL: i32 = 23;
const AUDIO_MASTER_GET_VENDOR_STRING: i32 = 32;
const AUDIO_MASTER_GET_PRODUCT_STRING: i32 = 33;
const AUDIO_MASTER_GET_VENDOR_VERSION: i32 = 34;
const AUDIO_MASTER_CAN_DO: i32 = 37;

const K_VST_MIDI_TYPE: i32 = 1;

type AudioMasterCallback = unsafe extern "C" fn(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize;

type DispatcherProc = unsafe extern "C" fn(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize;

type ProcessReplacingProc = unsafe extern "C" fn(
    effect: *mut AEffect,
    inputs: *const *const f32,
    outputs: *const *mut f32,
    sample_frames: i32,
);

#[repr(C)]
struct AEffect {
    magic: i32,
    dispatcher: DispatcherProc,
    _process: *const c_void,
    _set_parameter: *const c_void,
    _get_parameter: *const c_void,
    num_programs: i32,
    num_params: i32,
    num_inputs: i32,
    num_outputs: i32,
    flags: i32,
    _resvd1: isize,
    _resvd2: isize,
    initial_delay: i32,
    _real_qualities: i32,
    _off_qualities: i32,
    _io_ratio: f32,
    object: *mut c_void,
    user: *mut c_void,
    unique_id: i32,
    version: i32,
    process_replacing: ProcessReplacingProc,
    _process_double_replacing: *const c_void,
    _future: [u8; 56],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VstMidiEvent {
    r#type: i32,
    byte_size: i32,
    delta_frames: i32,
    flags: i32,
    note_length: i32,
    note_offset: i32,
    midi_data: [u8; 4],
    detune: i8,
    note_off_velocity: u8,
    reserved1: u8,
    reserved2: u8,
}

#[repr(C)]
struct VstTimeInfo {
    sample_pos: f64,
    sample_rate: f64,
    nano_seconds: f64,
    ppq_pos: f64,
    tempo: f64,
    bar_start_pos: f64,
    cycle_start_pos: f64,
    cycle_end_pos: f64,
    time_sig_numerator: i32,
    time_sig_denominator: i32,
    smpte_offset: i32,
    smpte_frame_rate: i32,
    samples_to_next_clock: i32,
    flags: i32,
}

#[repr(C)]
struct VstEventsBuf {
    num_events: i32,
    reserved: isize,
    events: [*mut VstMidiEvent; 64],
}

thread_local! {
    static TL_TIME_INFO: UnsafeCell<VstTimeInfo> = const {
        UnsafeCell::new(VstTimeInfo {
            sample_pos: 0.0,
            sample_rate: 44100.0,
            nano_seconds: 0.0,
            ppq_pos: 0.0,
            tempo: 140.0,
            bar_start_pos: 0.0,
            cycle_start_pos: 0.0,
            cycle_end_pos: 0.0,
            time_sig_numerator: 4,
            time_sig_denominator: 4,
            smpte_offset: 0,
            smpte_frame_rate: 0,
            samples_to_next_clock: 0,
            flags: (1 << 1) | (1 << 9) | (1 << 10) | (1 << 13), // playing | ppq | tempo | timesig
        })
    };
    static TL_SAMPLE_RATE: Cell<isize> = const { Cell::new(44100) };
    static TL_BLOCK_SIZE: Cell<isize> = const { Cell::new(1024) };
    static TL_PROCESS_LEVEL: Cell<isize> = const { Cell::new(2) }; // 2=realtime, 4=offline
}

unsafe extern "C" fn host_callback(
    _effect: *mut AEffect,
    opcode: i32,
    _index: i32,
    _value: isize,
    ptr: *mut c_void,
    _opt: f32,
) -> isize {
    match opcode {
        AUDIO_MASTER_VERSION => 2400,
        AUDIO_MASTER_CURRENT_ID => 0,
        AUDIO_MASTER_GET_TIME => TL_TIME_INFO.with(|c| c.get() as isize),
        AUDIO_MASTER_GET_SAMPLE_RATE => TL_SAMPLE_RATE.with(|c| c.get()),
        AUDIO_MASTER_GET_BLOCK_SIZE => TL_BLOCK_SIZE.with(|c| c.get()),
        AUDIO_MASTER_GET_CURRENT_PROCESS_LEVEL => TL_PROCESS_LEVEL.with(|c| c.get()),
        AUDIO_MASTER_GET_VENDOR_STRING => {
            if !ptr.is_null() {
                let s = b"PrismDAW\0";
                unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), ptr as *mut u8, s.len()) };
            }
            1
        }
        AUDIO_MASTER_GET_PRODUCT_STRING => {
            if !ptr.is_null() {
                let s = b"PrismDAW\0";
                unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), ptr as *mut u8, s.len()) };
            }
            1
        }
        AUDIO_MASTER_GET_VENDOR_VERSION => 1000,
        AUDIO_MASTER_CAN_DO => {
            if !ptr.is_null() {
                let s = unsafe { std::ffi::CStr::from_ptr(ptr as *const c_char) }.to_string_lossy();
                if matches!(
                    s.as_ref(),
                    "sendVstEvents" | "sendVstMidiEvent" | "sendVstTimeInfo" | "receiveVstEvents" | "receiveVstMidiEvent"
                ) {
                    return 1;
                }
            }
            0
        }
        _ => 0,
    }
}

/// Pure-Rust 64-bit VST2 host (zero C++ SDK dependencies!) for legacy `.dll`/`.so` instruments
/// such as `ABPL2.dll` (Ample Bass P Lite II), enabling both live playback and `.prismkit` capture.
pub struct Vst2Plugin {
    name: String,
    path: PathBuf,
    sample_rate: f64,
    max_block: usize,
    offline: bool,
    bpm: f64,
    time_sig_num: i32,
    time_sig_den: i32,
    sample_pos: i64,
    effect: *mut AEffect,
    num_inputs: usize,
    num_outputs: usize,
    dummy_ins: Vec<Vec<f32>>,
    extra_outs: Vec<Vec<f32>>,
    alive: Arc<AtomicBool>,
    _lib: Library,
}

unsafe impl Send for Vst2Plugin {}

impl Vst2Plugin {
    pub fn load(path: &Path, sample_rate: f64, max_block: usize) -> Result<Self> {
        Self::load_with_mode(path, sample_rate, max_block, false)
    }

    pub fn load_with_mode(
        path: &Path,
        sample_rate: f64,
        max_block: usize,
        offline: bool,
    ) -> Result<Self> {
        TL_SAMPLE_RATE.with(|c| c.set(sample_rate.round() as isize));
        TL_BLOCK_SIZE.with(|c| c.set(max_block as isize));
        TL_PROCESS_LEVEL.with(|c| c.set(if offline { 4 } else { 2 }));
        let lib = unsafe {
            Library::new(path)
                .with_context(|| format!("Failed to load VST2 library {}", path.display()))?
        };
        type VstMainFn = unsafe extern "C" fn(AudioMasterCallback) -> *mut AEffect;
        let entry: Symbol<VstMainFn> = unsafe {
            lib.get(b"VSTPluginMain\0")
                .or_else(|_| lib.get(b"main\0"))
                .with_context(|| format!("Missing VSTPluginMain in {}", path.display()))?
        };

        let effect = unsafe { entry(host_callback) };
        if effect.is_null() {
            return Err(anyhow!("VSTPluginMain returned null for {}", path.display()));
        }
        let magic = unsafe { (*effect).magic };
        if magic != VST_MAGIC {
            return Err(anyhow!("Invalid VST2 magic 0x{magic:08x} in {}", path.display()));
        }

        let num_inputs = unsafe { (*effect).num_inputs.max(0) as usize };
        let num_outputs = unsafe { (*effect).num_outputs.max(0) as usize };

        unsafe {
            let disp = (*effect).dispatcher;
            disp(effect, EFF_OPEN, 0, 0, std::ptr::null_mut(), 0.0);
            disp(effect, EFF_SET_SAMPLE_RATE, 0, 0, std::ptr::null_mut(), sample_rate as f32);
            disp(effect, EFF_SET_BLOCK_SIZE, 0, max_block as isize, std::ptr::null_mut(), 0.0);
            disp(effect, EFF_MAINS_CHANGED, 0, 1, std::ptr::null_mut(), 0.0);
            disp(effect, EFF_START_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
        }

        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("VST2 Plugin")
            .to_string();

        #[allow(unused_mut)]
        let mut plugin = Self {
            name,
            path: path.to_path_buf(),
            sample_rate,
            max_block,
            offline,
            bpm: 140.0,
            time_sig_num: 4,
            time_sig_den: 4,
            sample_pos: 0,
            effect,
            num_inputs,
            num_outputs,
            dummy_ins: vec![vec![0.0; max_block]; num_inputs.max(2)],
            extra_outs: vec![vec![0.0; max_block]; num_outputs.max(2)],
            alive: Arc::new(AtomicBool::new(true)),
            _lib: lib,
        };

        // JUCE-based VST2 sample instruments (like Ample Bass P Lite II / ABPL2.dll on Windows
        // or ABPL2.so via yabridge on Linux) finish loading their sample bank asynchronously.
        // Pump briefly during load so offline renders & auto-sampling get full bass audio!
        #[cfg(target_os = "windows")]
        plugin.warm_up_async_loader(1400);
        #[cfg(target_os = "linux")]
        plugin.warm_up_async_loader_linux(900);

        Ok(plugin)
    }

    #[cfg(target_os = "linux")]
    fn warm_up_async_loader_linux(&mut self, max_ms: u64) {
        let mut bl = vec![0.0f32; self.max_block.min(512)];
        let mut br = vec![0.0f32; self.max_block.min(512)];
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_millis(max_ms) {
            self.process(&[], &mut bl, &mut br);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.sample_pos = 0;
    }

    #[cfg(target_os = "windows")]
    fn warm_up_async_loader(&mut self, max_ms: u64) {
        #[repr(C)]
        struct WinMsg {
            hwnd: *mut c_void,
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
                hwnd: *mut c_void,
                min: u32,
                max: u32,
                remove: u32,
            ) -> i32;
            fn TranslateMessage(msg: *const WinMsg) -> i32;
            fn DispatchMessageW(msg: *const WinMsg) -> isize;
        }
        let mut bl = vec![0.0f32; self.max_block.min(512)];
        let mut br = vec![0.0f32; self.max_block.min(512)];
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_millis(max_ms) {
            unsafe {
                let mut msg: WinMsg = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, 1) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            self.process(&[], &mut bl, &mut br);
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_bpm(&mut self, bpm: f64) {
        self.bpm = bpm.clamp(20.0, 400.0);
    }

    pub fn set_time_sig(&mut self, num: u8, den: u8) {
        self.time_sig_num = (num.max(1)) as i32;
        self.time_sig_den = (den.max(1)) as i32;
    }

    pub fn get_state(&self) -> Result<Vec<u8>> {
        get_effect_chunk(self.effect as *mut c_void)
    }

    pub fn editor_handle(&self) -> Option<crate::editor::VstEditorHandle> {
        #[cfg(target_os = "windows")]
        {
            Some(crate::editor::VstEditorHandle::Vst2 {
                effect_addr: self.effect as usize,
                alive: Arc::clone(&self.alive),
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    pub fn set_state(&mut self, state_bytes: &[u8]) -> Result<()> {
        if state_bytes.is_empty() || state_bytes.starts_with(b"VC2!") {
            return Ok(());
        }
        unsafe {
            let disp = (*self.effect).dispatcher;
            let _ = disp(
                self.effect,
                EFF_SET_CHUNK,
                0,
                state_bytes.len() as isize,
                state_bytes.as_ptr() as *mut c_void,
                0.0,
            );
        }
        Ok(())
    }

    pub fn process(&mut self, events: &[MidiNoteEvent], out_l: &mut [f32], out_r: &mut [f32]) {
        let total = out_l.len().min(out_r.len());
        if total == 0 || self.num_outputs == 0 {
            return;
        }
        let mut offset = 0;
        while offset < total {
            let n = (total - offset).min(self.max_block);
            let mut midi_storage = [VstMidiEvent {
                r#type: K_VST_MIDI_TYPE,
                byte_size: std::mem::size_of::<VstMidiEvent>() as i32,
                delta_frames: 0,
                flags: 0,
                note_length: 0,
                note_offset: 0,
                midi_data: [0; 4],
                detune: 0,
                note_off_velocity: 0,
                reserved1: 0,
                reserved2: 0,
            }; 64];

            let mut ev_count = 0usize;
            for ev in events {
                let s = ev.sample_offset.max(0) as usize;
                if s >= offset && s < offset + n && ev_count < 64 {
                    let status = if ev.is_note_on { 0x90 } else { 0x80 };
                    let vel = if ev.is_note_on {
                        (ev.velocity.clamp(0.0, 1.0) * 127.0).round() as u8
                    } else {
                        0
                    };
                    midi_storage[ev_count].delta_frames = (s - offset) as i32;
                    midi_storage[ev_count].midi_data = [status, ev.pitch & 0x7F, vel, 0];
                    ev_count += 1;
                }
            }

            unsafe {
                TL_SAMPLE_RATE.with(|c| c.set(self.sample_rate.round() as isize));
                TL_BLOCK_SIZE.with(|c| c.set(n as isize));
                TL_PROCESS_LEVEL.with(|c| c.set(if self.offline { 4 } else { 2 }));
                TL_TIME_INFO.with(|cell| {
                    let ti = &mut *cell.get();
                    ti.sample_pos = self.sample_pos as f64;
                    ti.sample_rate = self.sample_rate;
                    ti.tempo = self.bpm;
                    ti.time_sig_numerator = self.time_sig_num;
                    ti.time_sig_denominator = self.time_sig_den;
                    ti.ppq_pos =
                        (self.sample_pos as f64 / self.sample_rate) * (self.bpm / 60.0);
                });

                if ev_count > 0 {
                    let mut buf = VstEventsBuf {
                        num_events: ev_count as i32,
                        reserved: 0,
                        events: [std::ptr::null_mut(); 64],
                    };
                    for i in 0..ev_count {
                        buf.events[i] = &mut midi_storage[i] as *mut VstMidiEvent;
                    }
                    let disp = (*self.effect).dispatcher;
                    disp(
                        self.effect,
                        EFF_PROCESS_EVENTS,
                        0,
                        0,
                        &mut buf as *mut VstEventsBuf as *mut c_void,
                        0.0,
                    );
                }

                let mut in_ptrs: Vec<*const f32> = self
                    .dummy_ins
                    .iter()
                    .take(self.num_inputs)
                    .map(|v| v.as_ptr())
                    .collect();

                out_l[offset..offset + n].fill(0.0);
                out_r[offset..offset + n].fill(0.0);
                let mut out_ptrs: Vec<*mut f32> = Vec::with_capacity(self.num_outputs);
                if self.num_outputs >= 1 {
                    out_ptrs.push(out_l[offset..].as_mut_ptr());
                }
                if self.num_outputs >= 2 {
                    out_ptrs.push(out_r[offset..].as_mut_ptr());
                }
                for ch in 2..self.num_outputs {
                    self.extra_outs[ch][..n].fill(0.0);
                    out_ptrs.push(self.extra_outs[ch].as_mut_ptr());
                }

                let proc_fn = (*self.effect).process_replacing;
                proc_fn(self.effect, in_ptrs.as_mut_ptr(), out_ptrs.as_mut_ptr(), n as i32);
                if self.num_outputs == 1 {
                    out_r[offset..offset + n].copy_from_slice(&out_l[offset..offset + n]);
                }
            }

            self.sample_pos += n as i64;
            offset += n;
        }
    }
}

impl Drop for Vst2Plugin {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        unsafe {
            let disp = (*self.effect).dispatcher;
            disp(self.effect, EFF_STOP_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
            disp(self.effect, EFF_MAINS_CHANGED, 0, 0, std::ptr::null_mut(), 0.0);
            disp(self.effect, EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
        }
    }
}

pub(crate) unsafe fn call_dispatcher(
    effect_raw: *mut c_void,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize {
    if effect_raw.is_null() {
        return 0;
    }
    let eff = effect_raw as *mut AEffect;
    unsafe {
        let disp = (*eff).dispatcher;
        disp(eff, opcode, index, value, ptr, opt)
    }
}

pub(crate) fn get_effect_chunk(effect_raw: *mut c_void) -> Result<Vec<u8>> {
    if effect_raw.is_null() {
        return Err(anyhow!("Null VST2 AEffect pointer"));
    }
    let mut chunk_ptr: *mut c_void = std::ptr::null_mut();
    let len = unsafe {
        call_dispatcher(
            effect_raw,
            EFF_GET_CHUNK,
            0,
            0,
            &mut chunk_ptr as *mut *mut c_void as *mut c_void,
            0.0,
        )
    };
    if len <= 0 || chunk_ptr.is_null() {
        return Err(anyhow!("VST2 effGetChunk returned empty state"));
    }
    let slice = unsafe { std::slice::from_raw_parts(chunk_ptr as *const u8, len as usize) };
    Ok(slice.to_vec())
}
