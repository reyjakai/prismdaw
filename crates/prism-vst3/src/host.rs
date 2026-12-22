use crate::scanner::resolve_vst3_binary;
use anyhow::{Context, Result, anyhow};
use libloading::{Library, Symbol};
use serde::{Deserialize, Serialize};
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use vst3::{
    Class, ComPtr, ComWrapper, Interface,
    Steinberg::{
        FUnknown, IBStream, IBStreamTrait, IBStream_::IStreamSeekMode_::*, IPluginBaseTrait,
        IPluginFactory, IPluginFactoryTrait, PClassInfo, TUID, int32, int64, kInvalidArgument,
        kNotImplemented, kResultFalse, kResultOk, tresult,
        Vst::{
            AudioBusBuffers, AudioBusBuffers__type0, BusDirections_::*, Event, Event_::EventFlags_::*,
            Event_::EventTypes_::*, Event__type0, IAudioProcessor, IAudioProcessorTrait, IComponent,
            IComponentTrait, IConnectionPoint, IConnectionPointTrait, IEditController,
            IEditControllerTrait, IEventList, IEventListTrait, IHostApplication,
            IHostApplicationTrait, MediaTypes_::*, NoteOffEvent, NoteOnEvent, ProcessContext,
            ProcessContext_::StatesAndFlags_::*, ProcessData, ProcessModes_::*, ProcessSetup,
            SpeakerArr::kStereo, String128, SymbolicSampleSizes_::kSample32,
        },
    },
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MidiNoteEvent {
    pub sample_offset: i32,
    pub is_note_on: bool,
    pub pitch: u8,
    pub velocity: f32,
}

impl MidiNoteEvent {
    pub fn note_on(sample_offset: i32, pitch: u8, velocity: f32) -> Self {
        Self {
            sample_offset,
            is_note_on: true,
            pitch,
            velocity,
        }
    }

    pub fn note_off(sample_offset: i32, pitch: u8) -> Self {
        Self {
            sample_offset,
            is_note_on: false,
            pitch,
            velocity: 0.0,
        }
    }
}

/// Minimal COM `IHostApplication` implementation identifying PrismDAW to VST3 plugins.
struct PrismHostApp;

impl Class for PrismHostApp {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for PrismHostApp {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let s = "PrismDAW";
        let buf = unsafe { &mut *name };
        buf.fill(0);
        for (i, ch) in s.encode_utf16().enumerate().take(127) {
            buf[i] = ch;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        _cid: *mut TUID,
        _iid: *mut TUID,
        obj: *mut *mut c_void,
    ) -> tresult {
        if !obj.is_null() {
            unsafe { *obj = std::ptr::null_mut() };
        }
        kNotImplemented
    }
}

/// Reusable zero-allocation COM `IEventList` for feeding MIDI NoteOn/NoteOff events per audio block.
struct SimpleEventList {
    events: UnsafeCell<Vec<Event>>,
}

impl SimpleEventList {
    fn new() -> Self {
        Self {
            events: UnsafeCell::new(Vec::with_capacity(128)),
        }
    }

    fn set_events(&self, midi_events: &[MidiNoteEvent]) {
        let list = unsafe { &mut *self.events.get() };
        list.clear();
        for ev in midi_events {
            let vst_ev = if ev.is_note_on {
                Event {
                    busIndex: 0,
                    sampleOffset: ev.sample_offset.max(0),
                    ppqPosition: 0.0,
                    flags: kIsLive as u16,
                    r#type: kNoteOnEvent as u16,
                    __field0: Event__type0 {
                        noteOn: NoteOnEvent {
                            channel: 0,
                            pitch: ev.pitch as i16,
                            tuning: 0.0,
                            velocity: ev.velocity.clamp(0.0, 1.0),
                            length: 0,
                            noteId: ev.pitch as i32,
                        },
                    },
                }
            } else {
                Event {
                    busIndex: 0,
                    sampleOffset: ev.sample_offset.max(0),
                    ppqPosition: 0.0,
                    flags: kIsLive as u16,
                    r#type: kNoteOffEvent as u16,
                    __field0: Event__type0 {
                        noteOff: NoteOffEvent {
                            channel: 0,
                            pitch: ev.pitch as i16,
                            velocity: 0.0,
                            noteId: ev.pitch as i32,
                            tuning: 0.0,
                        },
                    },
                }
            };
            list.push(vst_ev);
        }
    }
}

impl Class for SimpleEventList {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for SimpleEventList {
    unsafe fn getEventCount(&self) -> int32 {
        unsafe { (*self.events.get()).len() as int32 }
    }

    unsafe fn getEvent(&self, index: int32, e: *mut Event) -> tresult {
        let list = unsafe { &*self.events.get() };
        if index < 0 || (index as usize) >= list.len() || e.is_null() {
            return kInvalidArgument;
        }
        unsafe { *e = list[index as usize] };
        kResultOk
    }

    unsafe fn addEvent(&self, e: *mut Event) -> tresult {
        if e.is_null() {
            return kInvalidArgument;
        }
        unsafe { (*self.events.get()).push(*e) };
        kResultOk
    }
}

/// Read/write in-memory COM `IBStream` used to restore (`IComponent::setState`) and capture
/// (`IComponent::getState`) exact VST3 preset states.
struct MemoryBStream {
    data: UnsafeCell<Vec<u8>>,
    pos: UnsafeCell<usize>,
}

impl MemoryBStream {
    fn new(data: Vec<u8>) -> Self {
        Self {
            data: UnsafeCell::new(data),
            pos: UnsafeCell::new(0),
        }
    }

    fn take_bytes(&self) -> Vec<u8> {
        unsafe { (*self.data.get()).clone() }
    }
}

impl Class for MemoryBStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemoryBStream {
    unsafe fn read(
        &self,
        buffer: *mut c_void,
        num_bytes: int32,
        num_bytes_read: *mut int32,
    ) -> tresult {
        if buffer.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let data = unsafe { &*self.data.get() };
        let pos = unsafe { &mut *self.pos.get() };
        let avail = data.len().saturating_sub(*pos);
        let to_read = (num_bytes as usize).min(avail);
        if to_read > 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    data.as_ptr().add(*pos),
                    buffer as *mut u8,
                    to_read,
                );
            }
            *pos += to_read;
        }
        if !num_bytes_read.is_null() {
            unsafe { *num_bytes_read = to_read as int32 };
        }
        kResultOk
    }

    unsafe fn write(
        &self,
        buffer: *mut c_void,
        num_bytes: int32,
        num_bytes_written: *mut int32,
    ) -> tresult {
        if buffer.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let n = num_bytes as usize;
        let data = unsafe { &mut *self.data.get() };
        let pos = unsafe { &mut *self.pos.get() };
        if *pos + n > data.len() {
            data.resize(*pos + n, 0);
        }
        if n > 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    buffer as *const u8,
                    data.as_mut_ptr().add(*pos),
                    n,
                );
            }
            *pos += n;
        }
        if !num_bytes_written.is_null() {
            unsafe { *num_bytes_written = n as int32 };
        }
        kResultOk
    }

    unsafe fn seek(&self, offset: int64, mode: int32, result: *mut int64) -> tresult {
        let data_len = unsafe { (*self.data.get()).len() as i64 };
        let pos = unsafe { &mut *self.pos.get() };
        let base = match mode {
            x if x == kIBSeekSet as i32 => 0i64,
            x if x == kIBSeekCur as i32 => *pos as i64,
            x if x == kIBSeekEnd as i32 => data_len,
            _ => return kInvalidArgument,
        };
        let next = (base + offset).clamp(0, data_len) as usize;
        *pos = next;
        if !result.is_null() {
            unsafe { *result = next as int64 };
        }
        kResultOk
    }

    unsafe fn tell(&self, result: *mut int64) -> tresult {
        if result.is_null() {
            return kInvalidArgument;
        }
        unsafe { *result = (*self.pos.get()) as int64 };
        kResultOk
    }
}

pub(crate) fn get_component_state(component: &ComPtr<IComponent>) -> Result<Vec<u8>> {
    let stream = ComWrapper::new(MemoryBStream::new(Vec::with_capacity(4096)));
    let ptr = stream
        .as_com_ref::<IBStream>()
        .ok_or_else(|| anyhow!("Failed to create IBStream"))?
        .as_ptr();
    let res = unsafe { component.getState(ptr) };
    if res != kResultOk && res != kResultFalse {
        return Err(anyhow!("IComponent::getState returned {res}"));
    }
    Ok(stream.take_bytes())
}

/// Shared per-binary VST3 module handle so `InitDll()` / `ModuleEntry()` runs ONCE per DLL/SO
/// (required by EastWest Opus, Kontakt 7, and Steinberg VST3 spec!) instead of racing on every
/// track instance, and preventing crash-on-`FreeLibrary` teardown bugs in Kontakt 7 on Windows.
struct Vst3Module {
    lib: Library,
}

unsafe impl Send for Vst3Module {}
unsafe impl Sync for Vst3Module {}

impl Vst3Module {
    fn load_shared(bin_path: &Path) -> Result<Arc<Self>> {
        let key = std::fs::canonicalize(bin_path).unwrap_or_else(|_| bin_path.to_path_buf());
        #[cfg(target_os = "linux")]
        {
            static MODULES: OnceLock<Mutex<HashMap<PathBuf, std::sync::Weak<Vst3Module>>>> =
                OnceLock::new();
            let map = MODULES.get_or_init(|| Mutex::new(HashMap::new()));
            let mut guard = map
                .lock()
                .map_err(|_| anyhow!("VST3 module registry mutex poisoned"))?;
            if let Some(existing) = guard.get(&key).and_then(|w| w.upgrade()) {
                return Ok(existing);
            }
            use libloading::os::unix::Library as UnixLibrary;
            let ulib = unsafe {
                UnixLibrary::new(bin_path)
                    .with_context(|| format!("Failed to load VST3 library {}", bin_path.display()))?
            };
            let raw_handle = ulib.into_raw();
            let lib = Library::from(unsafe { UnixLibrary::from_raw(raw_handle) });
            if let Ok(entry_fn) =
                unsafe { lib.get::<unsafe extern "C" fn(*mut c_void) -> bool>(b"ModuleEntry\0") }
            {
                let _ = unsafe { entry_fn(raw_handle) };
            }
            let module = Arc::new(Self { lib });
            guard.insert(key, Arc::downgrade(&module));
            Ok(module)
        }
        #[cfg(not(target_os = "linux"))]
        {
            // Keep strong Arc cache on Windows/macOS so multi-instance sample players (Opus,
            // Kontakt 7) only run InitDll() once and never crash inside FreeLibrary while
            // background streaming/g3log threads are winding down!
            static MODULES: OnceLock<Mutex<HashMap<PathBuf, Arc<Vst3Module>>>> = OnceLock::new();
            let map = MODULES.get_or_init(|| Mutex::new(HashMap::new()));
            let mut guard = map
                .lock()
                .map_err(|_| anyhow!("VST3 module registry mutex poisoned"))?;
            if let Some(existing) = guard.get(&key) {
                return Ok(Arc::clone(existing));
            }
            let lib = unsafe {
                Library::new(bin_path)
                    .with_context(|| format!("Failed to load VST3 library {}", bin_path.display()))?
            };
            #[cfg(target_os = "windows")]
            if let Ok(init_fn) =
                unsafe { lib.get::<unsafe extern "system" fn() -> bool>(b"InitDll\0") }
            {
                let _ = unsafe { init_fn() };
            }
            let module = Arc::new(Self { lib });
            guard.insert(key, Arc::clone(&module));
            Ok(module)
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for Vst3Module {
    fn drop(&mut self) {
        unsafe {
            if let Ok(exit_fn) = self.lib.get::<unsafe extern "C" fn() -> bool>(b"ModuleExit\0") {
                let _ = exit_fn();
            }
        }
    }
}

/// Live in-process native VST3 plugin instance (zero C++ SDK dependencies!).
pub struct Vst3Plugin {
    name: String,
    path: PathBuf,
    sample_rate: f64,
    max_block: usize,
    offline: bool,
    bpm: f64,
    time_sig_num: i32,
    time_sig_den: i32,
    project_time_samples: i64,
    // Drop order matters: ALL COM pointers MUST be released BEFORE `ModuleExit()` / `dlclose`!
    controller: Option<ComPtr<IEditController>>,
    processor: Option<ComPtr<IAudioProcessor>>,
    component: Option<ComPtr<IComponent>>,
    factory: Option<ComPtr<IPluginFactory>>,
    _host_app: ComWrapper<PrismHostApp>,
    event_list: ComWrapper<SimpleEventList>,
    out_event_list: ComWrapper<SimpleEventList>,
    // Pre-allocated scratch for multi-out plugins (e.g. MLDrums 9 stereo buses) & dummy audio input
    extra_outs: Vec<Vec<f32>>,
    dummy_ins: Vec<Vec<f32>>,
    num_audio_in_channels: usize,
    num_audio_out_buses: usize,
    alive: Arc<AtomicBool>,
    _module: Arc<Vst3Module>,
}

// VST3 processor calls are exclusively serialized by the owning thread / Mutex in PrismDAW.
unsafe impl Send for Vst3Plugin {}

impl Vst3Plugin {
    pub fn load(path: &Path, sample_rate: f64, max_block: usize) -> Result<Self> {
        Self::load_with_mode(path, sample_rate, max_block, false)
    }

    pub fn load_with_mode(
        path: &Path,
        sample_rate: f64,
        max_block: usize,
        offline: bool,
    ) -> Result<Self> {
        let bin_path = resolve_vst3_binary(path)
            .ok_or_else(|| anyhow!("Could not resolve native binary inside {}", path.display()))?;

        // Load or reuse the shared VST3 module (calls InitDll / ModuleEntry exactly once per binary!)
        let module = Vst3Module::load_shared(&bin_path)?;

        type GetFactoryFn = unsafe extern "system" fn() -> *mut IPluginFactory;
        let get_factory: Symbol<GetFactoryFn> = unsafe {
            module
                .lib
                .get(b"GetPluginFactory\0")
                .with_context(|| format!("Missing GetPluginFactory in {}", bin_path.display()))?
        };

        let factory_raw = unsafe { get_factory() };
        let factory = unsafe { ComPtr::from_raw(factory_raw) }
            .ok_or_else(|| anyhow!("GetPluginFactory returned null for {}", bin_path.display()))?;

        // Find the first "Audio Module Class" in the factory
        let class_count = unsafe { factory.countClasses() };
        let mut chosen_cid: Option<TUID> = None;
        let mut chosen_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("VST3 Plugin")
            .to_string();

        for i in 0..class_count {
            let mut info: PClassInfo = unsafe { std::mem::zeroed() };
            if unsafe { factory.getClassInfo(i, &mut info) } == kResultOk {
                let cat = unsafe { CStr::from_ptr(info.category.as_ptr()) }
                    .to_string_lossy()
                    .to_string();
                let cname = unsafe { CStr::from_ptr(info.name.as_ptr()) }
                    .to_string_lossy()
                    .to_string();
                if cat == "Audio Module Class" {
                    chosen_cid = Some(info.cid);
                    if !cname.is_empty() {
                        chosen_name = cname;
                    }
                    break;
                }
            }
        }

        let cid = chosen_cid
            .ok_or_else(|| anyhow!("No 'Audio Module Class' found in {}", bin_path.display()))?;

        // Instantiate IComponent
        let mut comp_raw: *mut c_void = std::ptr::null_mut();
        let res = unsafe {
            factory.createInstance(
                cid.as_ptr(),
                IComponent::IID.as_ptr() as *const i8,
                &mut comp_raw,
            )
        };
        if res != kResultOk || comp_raw.is_null() {
            return Err(anyhow!(
                "Failed to instantiate IComponent for '{}' (tresult={res})",
                chosen_name
            ));
        }
        let component = unsafe { ComPtr::<IComponent>::from_raw(comp_raw as *mut IComponent) }
            .ok_or_else(|| anyhow!("Null IComponent pointer"))?;

        let host_app = ComWrapper::new(PrismHostApp);
        let host_unk = host_app
            .to_com_ptr::<FUnknown>()
            .ok_or_else(|| anyhow!("Failed to cast PrismHostApp to FUnknown"))?;

        let init_res = unsafe { component.initialize(host_unk.as_ptr()) };
        if init_res != kResultOk && init_res != kResultFalse {
            return Err(anyhow!(
                "IComponent::initialize failed for '{}' (tresult={init_res})",
                chosen_name
            ));
        }

        // Also initialize split IEditController if separate from IComponent (some plugins need this!)
        let mut controller: Option<ComPtr<IEditController>> = None;
        if component.cast::<IEditController>().is_none() {
            let mut ctrl_cid: TUID = [0; 16];
            if unsafe { component.getControllerClassId(&mut ctrl_cid) } == kResultOk {
                let mut ctrl_raw: *mut c_void = std::ptr::null_mut();
                if unsafe {
                    factory.createInstance(
                        ctrl_cid.as_ptr(),
                        IEditController::IID.as_ptr() as *const i8,
                        &mut ctrl_raw,
                    )
                } == kResultOk
                    && !ctrl_raw.is_null()
                {
                    if let Some(ctrl) =
                        unsafe { ComPtr::<IEditController>::from_raw(ctrl_raw as *mut IEditController) }
                    {
                        let _ = unsafe { ctrl.initialize(host_unk.as_ptr()) };
                        // Connect split IComponent <-> IEditController via IConnectionPoint (required
                        // by many JUCE & yabridge-bridged VST3 plugins for proper state/preset sync!)
                        if let (Some(comp_cp), Some(ctrl_cp)) = (
                            component.cast::<IConnectionPoint>(),
                            ctrl.cast::<IConnectionPoint>(),
                        ) {
                            unsafe {
                                let _ = comp_cp.connect(ctrl_cp.as_ptr());
                                let _ = ctrl_cp.connect(comp_cp.as_ptr());
                            }
                        }
                        controller = Some(ctrl);
                    }
                }
            }
        }

        let processor = component
            .cast::<IAudioProcessor>()
            .ok_or_else(|| anyhow!("Plugin '{}' does not implement IAudioProcessor", chosen_name))?;

        // Query & activate audio and event buses (support multi-out plugins like MLDrums 9 buses!)
        let num_audio_in = unsafe { component.getBusCount(kAudio as i32, kInput as i32) }.max(0);
        let num_audio_out = unsafe { component.getBusCount(kAudio as i32, kOutput as i32) }
            .clamp(0, 16) as usize;
        let num_event_in = unsafe { component.getBusCount(kEvent as i32, kInput as i32) }.max(0);

        // Request stereo arrangement on all audio buses
        let mut in_arr = [kStereo];
        let mut out_arr = vec![kStereo; num_audio_out.max(1)];
        unsafe {
            let _ = processor.setBusArrangements(
                if num_audio_in > 0 { in_arr.as_mut_ptr() } else { std::ptr::null_mut() },
                if num_audio_in > 0 { 1 } else { 0 },
                if num_audio_out > 0 { out_arr.as_mut_ptr() } else { std::ptr::null_mut() },
                num_audio_out as i32,
            );
        }

        if num_audio_in > 0 {
            let _ = unsafe { component.activateBus(kAudio as i32, kInput as i32, 0, 1) };
        }
        for bi in 0..num_audio_out {
            let _ = unsafe { component.activateBus(kAudio as i32, kOutput as i32, bi as i32, 1) };
        }
        if num_event_in > 0 {
            let _ = unsafe { component.activateBus(kEvent as i32, kInput as i32, 0, 1) };
        }

        let process_mode = if offline {
            kOffline as i32
        } else {
            kRealtime as i32
        };
        let mut setup = ProcessSetup {
            processMode: process_mode,
            symbolicSampleSize: kSample32 as i32,
            maxSamplesPerBlock: max_block as i32,
            sampleRate: sample_rate,
        };
        let setup_res = unsafe { processor.setupProcessing(&mut setup) };
        if setup_res != kResultOk && setup_res != kResultFalse {
            return Err(anyhow!(
                "setupProcessing failed for '{}' (tresult={setup_res})",
                chosen_name
            ));
        }

        let _ = unsafe { component.setActive(1) };
        let _ = unsafe { processor.setProcessing(1) };

        let num_audio_in_channels = if num_audio_in > 0 { 2 } else { 0 };
        let extra_out_chans = num_audio_out.saturating_sub(1) * 2;

        Ok(Self {
            name: chosen_name,
            path: path.to_path_buf(),
            sample_rate,
            max_block,
            offline,
            bpm: 140.0,
            time_sig_num: 4,
            time_sig_den: 4,
            project_time_samples: 0,
            controller,
            processor: Some(processor),
            component: Some(component),
            factory: Some(factory),
            _host_app: host_app,
            event_list: ComWrapper::new(SimpleEventList::new()),
            out_event_list: ComWrapper::new(SimpleEventList::new()),
            extra_outs: vec![vec![0.0; max_block]; extra_out_chans],
            dummy_ins: vec![vec![0.0; max_block]; 2],
            num_audio_in_channels,
            num_audio_out_buses: num_audio_out,
            alive: Arc::new(AtomicBool::new(true)),
            _module: module,
        })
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

    /// Capture the current VST3 binary preset / state blob (`IComponent::getState`).
    pub fn get_state(&self) -> Result<Vec<u8>> {
        let Some(component) = &self.component else {
            return Err(anyhow!("VST3 component not initialized"));
        };
        get_component_state(component)
    }

    /// Return a handle allowing the UI thread to host this plugin's native editor window live.
    pub fn editor_handle(&self) -> Option<crate::editor::VstEditorHandle> {
        #[cfg(target_os = "windows")]
        {
            let component = self.component.clone()?;
            let controller = self
                .controller
                .clone()
                .or_else(|| component.cast::<IEditController>())?;
            Some(crate::editor::VstEditorHandle::Vst3 {
                component,
                controller,
                alive: Arc::clone(&self.alive),
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    /// Restore an exact VST3 binary preset / state blob (e.g., extracted from FL Studio's `.flp`!).
    pub fn set_state(&mut self, state_bytes: &[u8]) -> Result<()> {
        if state_bytes.is_empty() {
            return Ok(());
        }
        let stream1 = ComWrapper::new(MemoryBStream::new(state_bytes.to_vec()));
        let ptr1 = stream1
            .as_com_ref::<IBStream>()
            .ok_or_else(|| anyhow!("Failed to create IBStream"))?
            .as_ptr();
        let Some(component) = &self.component else {
            return Err(anyhow!("VST3 component not initialized"));
        };
        let res = unsafe { component.setState(ptr1) };

        // Also mirror state to split IEditController if present
        if let Some(ctrl) = &self.controller {
            let stream2 = ComWrapper::new(MemoryBStream::new(state_bytes.to_vec()));
            if let Some(ptr2) = stream2.as_com_ref::<IBStream>() {
                let _ = unsafe { ctrl.setComponentState(ptr2.as_ptr()) };
            }
        } else if let Some(ctrl) = component.cast::<IEditController>() {
            let stream2 = ComWrapper::new(MemoryBStream::new(state_bytes.to_vec()));
            if let Some(ptr2) = stream2.as_com_ref::<IBStream>() {
                let _ = unsafe { ctrl.setComponentState(ptr2.as_ptr()) };
            }
        }

        if res != kResultOk && res != kResultFalse {
            return Err(anyhow!(
                "IComponent::setState returned {res} for '{}'",
                self.name
            ));
        }
        Ok(())
    }

    /// Process one audio block with sample-accurate MIDI NoteOn/NoteOff events into `out_l`/`out_r`.
    pub fn process(&mut self, events: &[MidiNoteEvent], out_l: &mut [f32], out_r: &mut [f32]) {
        let total = out_l.len().min(out_r.len());
        if total == 0 || self.num_audio_out_buses == 0 {
            return;
        }

        // Handle blocks larger than max_block by chunking cleanly
        let mut offset = 0;
        while offset < total {
            let n = (total - offset).min(self.max_block);
            let chunk_events: Vec<MidiNoteEvent> = events
                .iter()
                .filter(|e| {
                    let s = e.sample_offset.max(0) as usize;
                    s >= offset && s < offset + n
                })
                .map(|e| MidiNoteEvent {
                    sample_offset: e.sample_offset - offset as i32,
                    ..*e
                })
                .collect();

            self.process_chunk(
                &chunk_events,
                &mut out_l[offset..offset + n],
                &mut out_r[offset..offset + n],
            );
            offset += n;
        }
    }

    fn process_chunk(&mut self, events: &[MidiNoteEvent], out_l: &mut [f32], out_r: &mut [f32]) {
        let n = out_l.len();
        out_l.fill(0.0);
        out_r.fill(0.0);

        self.event_list.set_events(events);
        self.out_event_list.set_events(&[]);

        let mut in_ptrs = [
            self.dummy_ins[0].as_mut_ptr(),
            self.dummy_ins[1].as_mut_ptr(),
        ];

        // Build stereo channel-pointer pairs for bus 0 (main out_l/out_r) + auxiliary buses 1..N
        let mut bus_ptrs: [[*mut f32; 2]; 16] = [[std::ptr::null_mut(); 2]; 16];
        bus_ptrs[0] = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        for bi in 1..self.num_audio_out_buses {
            let idx = (bi - 1) * 2;
            self.extra_outs[idx][..n].fill(0.0);
            self.extra_outs[idx + 1][..n].fill(0.0);
            bus_ptrs[bi] = [
                self.extra_outs[idx].as_mut_ptr(),
                self.extra_outs[idx + 1].as_mut_ptr(),
            ];
        }

        let mut in_bus = AudioBusBuffers {
            numChannels: self.num_audio_in_channels as i32,
            silenceFlags: 0b11,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: in_ptrs.as_mut_ptr(),
            },
        };
        let mut out_buses: [AudioBusBuffers; 16] = std::array::from_fn(|bi| AudioBusBuffers {
            numChannels: 2,
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: bus_ptrs[bi].as_mut_ptr(),
            },
        });

        let mut ctx: ProcessContext = unsafe { std::mem::zeroed() };
        ctx.state = (kPlaying | kTempoValid | kTimeSigValid | kProjectTimeMusicValid) as u32;
        ctx.sampleRate = self.sample_rate;
        ctx.projectTimeSamples = self.project_time_samples;
        ctx.tempo = self.bpm;
        ctx.timeSigNumerator = self.time_sig_num;
        ctx.timeSigDenominator = self.time_sig_den;
        ctx.projectTimeMusic =
            (self.project_time_samples as f64 / self.sample_rate) * (self.bpm / 60.0);

        let in_ev_ptr = self
            .event_list
            .as_com_ref::<IEventList>()
            .map(|r| r.as_ptr())
            .unwrap_or(std::ptr::null_mut());
        let out_ev_ptr = self
            .out_event_list
            .as_com_ref::<IEventList>()
            .map(|r| r.as_ptr())
            .unwrap_or(std::ptr::null_mut());

        let mut data = ProcessData {
            processMode: if self.offline {
                kOffline as i32
            } else {
                kRealtime as i32
            },
            symbolicSampleSize: kSample32 as i32,
            numSamples: n as i32,
            numInputs: if self.num_audio_in_channels > 0 { 1 } else { 0 },
            numOutputs: self.num_audio_out_buses as i32,
            inputs: if self.num_audio_in_channels > 0 {
                &mut in_bus
            } else {
                std::ptr::null_mut()
            },
            outputs: out_buses.as_mut_ptr(),
            inputParameterChanges: std::ptr::null_mut(),
            outputParameterChanges: std::ptr::null_mut(),
            inputEvents: in_ev_ptr,
            outputEvents: out_ev_ptr,
            processContext: &mut ctx,
        };

        if let Some(processor) = &self.processor {
            unsafe {
                let _ = processor.process(&mut data);
            }
        }
        self.project_time_samples += n as i64;
    }
}

impl Drop for Vst3Plugin {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        unsafe {
            if let Some(processor) = &self.processor {
                let _ = processor.setProcessing(0);
            }
            if let Some(component) = &self.component {
                let _ = component.setActive(0);
                if let Some(ctrl) = &self.controller {
                    if let (Some(comp_cp), Some(ctrl_cp)) = (
                        component.cast::<IConnectionPoint>(),
                        ctrl.cast::<IConnectionPoint>(),
                    ) {
                        let _ = comp_cp.disconnect(ctrl_cp.as_ptr());
                        let _ = ctrl_cp.disconnect(comp_cp.as_ptr());
                    }
                    let _ = ctrl.terminate();
                }
                let _ = component.terminate();
            }
            // CRITICAL (especially for yabridge on Linux!): drop ALL COM pointers to refcount 0
            // BEFORE `_module` drops and calls `ModuleExit()` / `dlclose`, otherwise yabridge's
            // C++ bridge threads abort with `terminate called without an active exception`!
            self.controller = None;
            self.processor = None;
            self.component = None;
            self.factory = None;
        }
    }
}
