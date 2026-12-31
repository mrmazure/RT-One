//! Plugins VST3 (`.vst3`).
#![allow(non_snake_case)]

use super::*;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface};

/// Dernière valeur de chaque paramètre modifié (identifiant, valeur 0..1).
type Edits = Arc<Mutex<Vec<(ParamID, ParamValue)>>>;

fn put(e: &Edits, id: ParamID, v: ParamValue) {
    let mut g = lock(e);
    match g.iter_mut().find(|x| x.0 == id) {
        Some(x) => x.1 = v,
        None => g.push((id, v)),
    }
}

// ---------------------------------------------------------------- Objets fournis au plugin

/// Réglages d'un plugin, au plus : une position absurde ne doit pas demander toute la mémoire.
const STREAM_MAX: usize = 1 << 30;

/// Flux en mémoire (réglages).
struct Stream(Mutex<(Vec<u8>, usize)>);

impl Stream {
    fn new(v: Vec<u8>) -> ComWrapper<Stream> {
        ComWrapper::new(Stream(Mutex::new((v, 0))))
    }
}

impl Class for Stream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for Stream {
    unsafe fn read(&self, buffer: *mut c_void, numBytes: int32, numBytesRead: *mut int32) -> tresult {
        if buffer.is_null() && numBytes > 0 {
            return kInvalidArgument;
        }
        let mut g = lock(&self.0);
        let from = g.1.min(g.0.len());
        let n = (g.0.len() - from).min(numBytes.max(0) as usize);
        if n > 0 {
            std::ptr::copy_nonoverlapping(g.0.as_ptr().add(from), buffer as *mut u8, n);
        }
        g.1 = from + n;
        if !numBytesRead.is_null() {
            *numBytesRead = n as int32;
        }
        kResultOk
    }
    unsafe fn write(&self, buffer: *mut c_void, numBytes: int32, numBytesWritten: *mut int32) -> tresult {
        let n = numBytes.max(0) as usize;
        let mut g = lock(&self.0);
        if n == 0 {
            if !numBytesWritten.is_null() {
                *numBytesWritten = 0;
            }
            return kResultOk;
        }
        let at = g.1;
        let Some(end) = at.checked_add(n).filter(|e| *e <= STREAM_MAX) else { return kOutOfMemory };
        if buffer.is_null() {
            return kInvalidArgument;
        }
        if g.0.len() < end {
            g.0.resize(end, 0);
        }
        std::ptr::copy_nonoverlapping(buffer as *const u8, g.0.as_mut_ptr().add(at), n);
        g.1 = end;
        if !numBytesWritten.is_null() {
            *numBytesWritten = n as int32;
        }
        kResultOk
    }
    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let mut g = lock(&self.0);
        let base = match mode {
            0 => 0,
            1 => g.1 as i64,
            2 => g.0.len() as i64,
            _ => return kInvalidArgument,
        };
        g.1 = base.saturating_add(pos).max(0) as usize;
        if !result.is_null() {
            *result = g.1 as i64;
        }
        kResultOk
    }
    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        *pos = lock(&self.0).1 as i64;
        kResultOk
    }
}

enum Attr {
    Int(i64),
    Float(f64),
    Str(Vec<u16>),
    Bin(Box<[u8]>),
}

#[derive(Default)]
struct Attrs(Mutex<HashMap<Vec<u8>, Attr>>, Mutex<std::collections::VecDeque<Attr>>);

/// Valeurs remplacées gardées un moment : le plugin peut encore lire celle qu'on vient de lui donner.
const OLD_KEPT: usize = 16;

impl Class for Attrs {
    type Interfaces = (IAttributeList,);
}

impl Attrs {
    unsafe fn set(&self, id: *const c_char, a: Attr) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        let old = lock(&self.0).insert(CStr::from_ptr(id).to_bytes().to_vec(), a);
        if let Some(old @ Attr::Bin(_)) = old {
            let mut kept = lock(&self.1);
            kept.push_back(old);
            if kept.len() > OLD_KEPT {
                kept.pop_front();
            }
        }
        kResultOk
    }
    unsafe fn get(&self, id: *const c_char, f: impl FnOnce(&Attr) -> bool) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        match lock(&self.0).get(CStr::from_ptr(id).to_bytes()) {
            Some(a) if f(a) => kResultOk,
            _ => kResultFalse,
        }
    }
}

impl IAttributeListTrait for Attrs {
    unsafe fn setInt(&self, id: *const c_char, value: int64) -> tresult {
        self.set(id, Attr::Int(value))
    }
    unsafe fn getInt(&self, id: *const c_char, value: *mut int64) -> tresult {
        if value.is_null() {
            return kInvalidArgument;
        }
        self.get(id, |a| if let Attr::Int(v) = a { *value = *v; true } else { false })
    }
    unsafe fn setFloat(&self, id: *const c_char, value: f64) -> tresult {
        self.set(id, Attr::Float(value))
    }
    unsafe fn getFloat(&self, id: *const c_char, value: *mut f64) -> tresult {
        if value.is_null() {
            return kInvalidArgument;
        }
        self.get(id, |a| if let Attr::Float(v) = a { *value = *v; true } else { false })
    }
    unsafe fn setString(&self, id: *const c_char, string: *const TChar) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        let n = (0..).take_while(|i| *string.add(*i) != 0).count();
        self.set(id, Attr::Str(std::slice::from_raw_parts(string as *const u16, n).to_vec()))
    }
    unsafe fn getString(&self, id: *const c_char, string: *mut TChar, sizeInBytes: uint32) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        let room = sizeInBytes as usize / 2;
        self.get(id, |a| match a {
            Attr::Str(s) if room > 0 => {
                let n = s.len().min(room - 1);
                std::ptr::copy_nonoverlapping(s.as_ptr(), string as *mut u16, n);
                *(string as *mut u16).add(n) = 0;
                true
            }
            _ => false,
        })
    }
    unsafe fn setBinary(&self, id: *const c_char, data: *const c_void, sizeInBytes: uint32) -> tresult {
        let v = if data.is_null() { vec![] } else { std::slice::from_raw_parts(data as *const u8, sizeInBytes as usize).to_vec() };
        self.set(id, Attr::Bin(v.into()))
    }
    unsafe fn getBinary(&self, id: *const c_char, data: *mut *const c_void, sizeInBytes: *mut uint32) -> tresult {
        if data.is_null() || sizeInBytes.is_null() {
            return kInvalidArgument;
        }
        self.get(id, |a| {
            let Attr::Bin(b) = a else { return false };
            *data = b.as_ptr() as *const c_void;
            *sizeInBytes = b.len() as uint32;
            true
        })
    }
}

/// Message entre les deux moitiés (son / interface) d'un plugin.
struct Message {
    /// Le nom en cours est le dernier. Les précédents restent en mémoire autant que le message : le plugin peut encore les lire.
    ids: Mutex<Vec<std::ffi::CString>>,
    attrs: ComWrapper<Attrs>,
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        lock(&self.ids).last().map_or(c"".as_ptr(), |s| s.as_ptr())
    }
    unsafe fn setMessageID(&self, id: FIDString) {
        let new: std::ffi::CString = if id.is_null() { Default::default() } else { CStr::from_ptr(id).to_owned() };
        let mut ids = lock(&self.ids);
        if ids.last() != Some(&new) {
            ids.push(new);
        }
    }
    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attrs.as_com_ref::<IAttributeList>().map_or(null_mut(), |r| r.as_ptr())
    }
}

/// RT One vu par le plugin : son nom, ses messages, et les réglages faits dans la fenêtre.
struct Host {
    edits: Edits,
}

impl Class for Host {
    type Interfaces = (IHostApplication, IComponentHandler);
}

impl IHostApplicationTrait for Host {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        for (d, s) in (*name).iter_mut().zip("RT One\0".encode_utf16()) {
            *d = s as _;
        }
        kResultOk
    }
    unsafe fn createInstance(&self, cid: *mut TUID, _iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        if cid.is_null() || obj.is_null() {
            return kInvalidArgument;
        }
        if *cid == IMessage_iid {
            let m = ComWrapper::new(Message { ids: Default::default(), attrs: ComWrapper::new(Attrs::default()) });
            *obj = m.to_com_ptr::<IMessage>().map_or(null_mut(), |p| p.into_raw() as *mut c_void);
            kResultOk
        } else if *cid == IAttributeList_iid {
            *obj = ComWrapper::new(Attrs::default()).to_com_ptr::<IAttributeList>().map_or(null_mut(), |p| p.into_raw() as *mut c_void);
            kResultOk
        } else {
            *obj = null_mut();
            kNoInterface
        }
    }
}

impl IComponentHandlerTrait for Host {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn performEdit(&self, id: ParamID, valueNormalized: ParamValue) -> tresult {
        put(&self.edits, id, valueNormalized);
        kResultOk
    }
    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn restartComponent(&self, _flags: int32) -> tresult {
        kResultOk
    }
}

struct Queue {
    id: ParamID,
    points: Mutex<Vec<(int32, ParamValue)>>,
}

impl Class for Queue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for Queue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id
    }
    unsafe fn getPointCount(&self) -> int32 {
        lock(&self.points).len() as int32
    }
    unsafe fn getPoint(&self, index: int32, sampleOffset: *mut int32, value: *mut ParamValue) -> tresult {
        if sampleOffset.is_null() || value.is_null() {
            return kInvalidArgument;
        }
        match lock(&self.points).get(index as usize) {
            Some((o, v)) => {
                *sampleOffset = *o;
                *value = *v;
                kResultOk
            }
            None => kInvalidArgument,
        }
    }
    unsafe fn addPoint(&self, sampleOffset: int32, value: ParamValue, index: *mut int32) -> tresult {
        let mut p = lock(&self.points);
        p.push((sampleOffset, value));
        if !index.is_null() {
            *index = p.len() as int32 - 1;
        }
        kResultOk
    }
}

/// Paramètres modifiés pendant un bloc, dans un sens ou dans l'autre.
#[derive(Default)]
struct Changes(Mutex<Vec<ComWrapper<Queue>>>);

impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}

fn queue_ptr(q: &ComWrapper<Queue>) -> *mut IParamValueQueue {
    q.as_com_ref::<IParamValueQueue>().map_or(null_mut(), |r| r.as_ptr())
}

impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        lock(&self.0).len() as int32
    }
    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        lock(&self.0).get(index as usize).map_or(null_mut(), queue_ptr)
    }
    unsafe fn addParameterData(&self, id: *const ParamID, index: *mut int32) -> *mut IParamValueQueue {
        if id.is_null() {
            return null_mut();
        }
        let mut g = lock(&self.0);
        let i = g.iter().position(|q| q.id == *id).unwrap_or_else(|| {
            g.push(ComWrapper::new(Queue { id: *id, points: Mutex::default() }));
            g.len() - 1
        });
        if !index.is_null() {
            *index = i as int32;
        }
        queue_ptr(&g[i])
    }
}

/// Le plugin demande une autre taille de fenêtre.
struct Frame(Rc<Window>);

impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, newSize: *mut ViewRect) -> tresult {
        let (Some(v), false) = (ComRef::from_raw(view), newSize.is_null()) else { return kInvalidArgument };
        let mut r = *newSize;
        self.0.set_size(r.right - r.left, r.bottom - r.top);
        v.onSize(&mut r)
    }
}

// ---------------------------------------------------------------- Instance

const AUDIO: MediaType = MediaTypes_::kAudio as MediaType;
const IN: BusDirection = BusDirections_::kInput as BusDirection;
const OUT: BusDirection = BusDirections_::kOutput as BusDirection;

pub struct V3 {
    name: String,
    /// Avant `component` : ils sont libérés dans cet ordre, comme l'attend master_me.
    processor: ComPtr<IAudioProcessor>,
    component: ComPtr<IComponent>,
    controller: Option<ComPtr<IEditController>>,
    /// Le contrôleur est un objet à part (à initialiser et terminer séparément).
    split: bool,
    /// Mis en marche : seul cas où il faut l'arrêter avant de le terminer.
    active: bool,
    links: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    /// Canaux de chaque bus d'entrée et de sortie.
    in_bus: Vec<usize>,
    out_bus: Vec<usize>,
    buf: Buffers,
    edits: Edits,
    /// Valeurs renvoyées par le traitement (indicateurs), pour l'interface.
    feedback: Edits,
    rate: f64,
    pos: i64,
    _host: ComWrapper<Host>,
}

unsafe fn instance<I: Interface>(f: &ComPtr<IPluginFactory>, cid: &TUID) -> Option<ComPtr<I>> {
    let mut obj = null_mut();
    let iid = I::IID;
    if f.createInstance(cid.as_ptr(), iid.as_ptr() as FIDString, &mut obj) != kResultOk {
        return None;
    }
    ComPtr::from_raw(obj as *mut I)
}

impl V3 {
    pub fn new(factory: *mut c_void, rate: f64) -> Result<Self, String> {
        unsafe {
            let f = ComPtr::from_raw(factory as *mut IPluginFactory).ok_or(t!("Le plugin VST3 a refusé de démarrer"))?;
            // Un fichier peut contenir plusieurs plugins : le premier effet stéréo est retenu.
            let mut err = t!("Aucun effet audio dans ce fichier VST3").to_string();
            for i in 0..f.countClasses() {
                let mut info: PClassInfo = std::mem::zeroed();
                if f.getClassInfo(i, &mut info) != kResultOk || text(&info.category) != "Audio Module Class" {
                    continue;
                }
                match V3::start(&f, &info.cid, text(&info.name), rate) {
                    Ok(p) => return Ok(p),
                    Err(e) => err = e,
                }
            }
            Err(err)
        }
    }

    unsafe fn start(f: &ComPtr<IPluginFactory>, cid: &TUID, name: String, rate: f64) -> Result<Self, String> {
        let edits = Edits::default();
        let host = ComWrapper::new(Host { edits: edits.clone() });
        let ctx = host.as_com_ref::<IHostApplication>().unwrap().as_ptr() as *mut FUnknown;
        let component: ComPtr<IComponent> = instance(f, cid).ok_or(t!("Le plugin VST3 a refusé de démarrer"))?;
        if component.initialize(ctx) != kResultOk {
            return Err(t!("Le plugin VST3 n'a pas pu s'initialiser").into());
        }
        let Some(processor) = component.cast::<IAudioProcessor>() else {
            component.terminate();
            return Err(t!("Ce plugin VST3 ne traite pas le son").into());
        };
        // À partir d'ici, abandonner `p` termine proprement le plugin.
        let mut p = V3 {
            name,
            component,
            processor,
            controller: None,
            split: false,
            active: false,
            links: None,
            in_bus: vec![],
            out_bus: vec![],
            buf: Buffers::new(0, 0),
            edits,
            feedback: Edits::default(),
            rate,
            pos: 0,
            _host: host.clone(),
        };
        p.controller = p.component.cast::<IEditController>();
        if p.controller.is_none() {
            let mut id: TUID = std::mem::zeroed();
            if p.component.getControllerClassId(&mut id) == kResultOk {
                if let Some(c) = instance::<IEditController>(f, &id) {
                    if c.initialize(ctx) == kResultOk {
                        p.controller = Some(c);
                        p.split = true;
                    }
                }
            }
        }
        if let Some(c) = &p.controller {
            c.setComponentHandler(host.as_com_ref::<IComponentHandler>().unwrap().as_ptr());
            if p.split {
                if let (Some(a), Some(b)) = (p.component.cast::<IConnectionPoint>(), c.cast::<IConnectionPoint>()) {
                    a.connect(b.as_ptr());
                    b.connect(a.as_ptr());
                    p.links = Some((a, b));
                }
            }
        }
        // Le contrôleur part des mêmes valeurs que le traitement.
        if let Some(s) = p.component_state() {
            p.sync_controller(&s);
        }

        // Entrée et sortie principales en stéréo ; les autres bus gardent leur disposition.
        let arrangements = |dir| -> Vec<SpeakerArrangement> {
            (0..p.component.getBusCount(AUDIO, dir))
                .map(|i| {
                    let mut a: SpeakerArrangement = 0;
                    p.processor.getBusArrangement(dir, i, &mut a);
                    if i == 0 { SpeakerArr::kStereo } else { a }
                })
                .collect()
        };
        let (mut ia, mut oa) = (arrangements(IN), arrangements(OUT));
        p.processor.setBusArrangements(ia.as_mut_ptr(), ia.len() as int32, oa.as_mut_ptr(), oa.len() as int32);
        let channels = |dir| -> Vec<usize> {
            (0..p.component.getBusCount(AUDIO, dir))
                .map(|i| {
                    let mut b: BusInfo = std::mem::zeroed();
                    p.component.getBusInfo(AUDIO, dir, i, &mut b);
                    b.channelCount.max(0) as usize
                })
                .collect()
        };
        let (ib, ob) = (channels(IN), channels(OUT));
        if ib.first() != Some(&2) || ob.first() != Some(&2) {
            return Err(crate::i18n::tr(NOT_STEREO).into());
        }
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime as int32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as int32,
            maxSamplesPerBlock: BLOCK as int32,
            sampleRate: rate,
        };
        if p.processor.setupProcessing(&mut setup) != kResultOk {
            return Err(tf!("Le plugin VST3 refuse la fréquence {rate} Hz"));
        }
        for (dir, n) in [(IN, ib.len()), (OUT, ob.len())] {
            for i in 0..n {
                p.component.activateBus(AUDIO, dir, i as int32, (i == 0) as TBool);
            }
        }
        p.buf = Buffers::new(ib.iter().sum(), ob.iter().sum());
        p.in_bus = ib;
        p.out_bus = ob;
        p.active = true;
        p.component.setActive(1);
        p.processor.setProcessing(1);
        Ok(p)
    }

    unsafe fn component_state(&self) -> Option<Vec<u8>> {
        let s = Stream::new(vec![]);
        let ok = self.component.getState(s.as_com_ref::<IBStream>()?.as_ptr()) == kResultOk;
        ok.then(|| std::mem::take(&mut lock(&s.0).0))
    }

    unsafe fn sync_controller(&self, comp: &[u8]) {
        if let Some(c) = &self.controller {
            let s = Stream::new(comp.to_vec());
            c.setComponentState(s.as_com_ref::<IBStream>().unwrap().as_ptr());
        }
    }
}

impl Drop for V3 {
    fn drop(&mut self) {
        unsafe {
            if self.active {
                self.processor.setProcessing(0);
                self.component.setActive(0);
            }
            if let Some((a, b)) = self.links.take() {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            if let Some(c) = self.controller.take() {
                c.setComponentHandler(null_mut());
                if self.split {
                    c.terminate();
                }
            }
            self.component.terminate();
        }
    }
}

/// Répartit les canaux de `bufs` entre les bus.
fn buses(sizes: &[usize], ptrs: &mut [*mut f32]) -> Vec<AudioBusBuffers> {
    let mut at = 0;
    sizes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let b = AudioBusBuffers {
                numChannels: *n as int32,
                // Bus annexes (side-chain) : signalés muets.
                silenceFlags: if i == 0 { 0 } else { (1u64 << (*n).min(63)) - 1 },
                __field0: AudioBusBuffers__type0 { channelBuffers32: unsafe { ptrs.as_mut_ptr().add(at) } },
            };
            at += n;
            b
        })
        .collect()
}

impl V3 {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn buffers(&mut self) -> &mut Buffers {
        &mut self.buf
    }
    pub fn process(&mut self, n: usize) {
        let edits = std::mem::take(&mut *lock(&self.edits));
        let ins = ComWrapper::new(Changes(Mutex::new(
            edits.into_iter().map(|(id, v)| ComWrapper::new(Queue { id, points: Mutex::new(vec![(0, v)]) })).collect(),
        )));
        let outs = ComWrapper::new(Changes::default());
        let mut ip: Vec<*mut f32> = self.buf.ins.iter_mut().map(|b| b.as_mut_ptr()).collect();
        let mut op: Vec<*mut f32> = self.buf.outs.iter_mut().map(|b| b.as_mut_ptr()).collect();
        let mut ib = buses(&self.in_bus, &mut ip);
        let mut ob = buses(&self.out_bus, &mut op);
        unsafe {
            let mut ctx: ProcessContext = std::mem::zeroed();
            ctx.state = ProcessContext_::StatesAndFlags_::kPlaying as uint32;
            ctx.sampleRate = self.rate;
            ctx.projectTimeSamples = self.pos;
            let mut data = ProcessData {
                processMode: ProcessModes_::kRealtime as int32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as int32,
                numSamples: n as int32,
                numInputs: ib.len() as int32,
                numOutputs: ob.len() as int32,
                inputs: ib.as_mut_ptr(),
                outputs: ob.as_mut_ptr(),
                inputParameterChanges: ins.as_com_ref::<IParameterChanges>().unwrap().as_ptr(),
                outputParameterChanges: outs.as_com_ref::<IParameterChanges>().unwrap().as_ptr(),
                inputEvents: null_mut(),
                outputEvents: null_mut(),
                processContext: &mut ctx,
            };
            self.processor.process(&mut data);
        }
        self.pos += n as i64;
        for q in lock(&outs.0).iter() {
            if let Some((_, v)) = lock(&q.points).last() {
                put(&self.feedback, q.id, *v);
            }
        }
    }
    /// `3`, longueur (u32) des réglages du traitement, ces réglages, puis ceux de l'interface.
    pub fn state(&self) -> Option<Vec<u8>> {
        unsafe {
            let comp = self.component_state()?;
            let mut v = vec![3u8];
            v.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            v.extend_from_slice(&comp);
            if let Some(c) = &self.controller {
                let s = Stream::new(vec![]);
                if c.getState(s.as_com_ref::<IBStream>()?.as_ptr()) == kResultOk {
                    v.extend_from_slice(&lock(&s.0).0);
                }
            }
            Some(v)
        }
    }
    pub fn set_state(&self, s: &[u8]) {
        let Some((head, rest)) = s.split_at_checked(5) else { return };
        let n = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        let (3, Some((comp, ctrl))) = (head[0], rest.split_at_checked(n)) else { return };
        unsafe {
            self.component.setState(Stream::new(comp.to_vec()).as_com_ref::<IBStream>().unwrap().as_ptr());
            self.sync_controller(comp);
            if let (Some(c), false) = (&self.controller, ctrl.is_empty()) {
                c.setState(Stream::new(ctrl.to_vec()).as_com_ref::<IBStream>().unwrap().as_ptr());
            }
        }
    }
    #[cfg(test)]
    pub fn params(&self) -> Vec<(ParamID, ParamValue)> {
        let Some(c) = &self.controller else { return vec![] };
        let read = |i| unsafe {
            let mut p: ParameterInfo = std::mem::zeroed();
            c.getParameterInfo(i, &mut p);
            // Les indicateurs (vumètres) ne sont pas des réglages.
            let meter = p.flags & ParameterInfo_::ParameterFlags_::kIsReadOnly as int32 != 0;
            (p.id, if meter { 0.0 } else { c.getParamNormalized(p.id) })
        };
        (0..unsafe { c.getParameterCount() }).map(read).collect()
    }
    pub fn view(&self) -> Option<V3View> {
        let c = self.controller.clone()?;
        let view = unsafe { ComPtr::from_raw(c.createView(ViewType::kEditor)) }?;
        if unsafe { view.isPlatformTypeSupported(sys::VIEW_TYPE) } != kResultTrue {
            return None;
        }
        Some(V3View { view, controller: c, feedback: self.feedback.clone(), #[cfg(test)] edits: self.edits.clone(), frame: RefCell::new(None) })
    }
}

/// Interface graphique d'un plugin, posée dans une fenêtre de RT One.
pub struct V3View {
    view: ComPtr<IPlugView>,
    controller: ComPtr<IEditController>,
    feedback: Edits,
    #[cfg(test)]
    edits: Edits,
    frame: RefCell<Option<ComWrapper<Frame>>>,
}

impl V3View {
    /// Rend la taille voulue.
    pub fn open(&self, window: &Rc<Window>) -> Option<(i32, i32)> {
        unsafe {
            let frame = ComWrapper::new(Frame(window.clone()));
            self.view.setFrame(frame.as_com_ref::<IPlugFrame>().unwrap().as_ptr());
            *self.frame.borrow_mut() = Some(frame);
            // Sous macOS, le système s'occupe de l'échelle.
            #[cfg(target_os = "windows")]
            if let Some(s) = self.view.cast::<IPlugViewContentScaleSupport>() {
                s.setContentScaleFactor(window.scale());
            }
            // La fenêtre a déjà la bonne taille quand le plugin s'y installe.
            let size = || {
                let mut r: ViewRect = std::mem::zeroed();
                let ok = self.view.getSize(&mut r) == kResultOk;
                Some((r.right - r.left, r.bottom - r.top)).filter(|(w, h)| ok && *w > 0 && *h > 0)
            };
            if let Some((w, h)) = size() {
                window.set_size(w, h);
            }
            if self.view.attached(window.parent(), sys::VIEW_TYPE) != kResultOk {
                self.view.setFrame(null_mut());
                return None;
            }
            size().or(Some((800, 600)))
        }
    }
    pub fn resizable(&self) -> bool {
        unsafe { self.view.canResize() == kResultTrue }
    }
    pub fn resized(&self, w: i32, h: i32) {
        unsafe {
            let mut now: ViewRect = std::mem::zeroed();
            self.view.getSize(&mut now);
            if self.resizable() && (now.right - now.left, now.bottom - now.top) != (w, h) {
                let mut r = ViewRect { left: 0, top: 0, right: w, bottom: h };
                self.view.checkSizeConstraint(&mut r);
                self.view.onSize(&mut r);
            }
        }
    }
    pub fn idle(&self) {
        for (id, v) in std::mem::take(&mut *lock(&self.feedback)) {
            unsafe { self.controller.setParamNormalized(id, v) };
        }
    }
    pub fn close(&self) {
        unsafe {
            self.view.setFrame(null_mut());
            self.view.removed();
        }
    }
    #[cfg(test)]
    pub fn test_edit(&self) {
        unsafe {
            // Les derniers : les premiers sont parfois des paramètres internes au format.
            let mut left = 12;
            for i in (0..self.controller.getParameterCount()).rev() {
                let mut p: ParameterInfo = std::mem::zeroed();
                self.controller.getParameterInfo(i, &mut p);
                if p.flags & 1 == 0 || left == 0 {
                    continue;
                }
                left -= 1;
                // Des valeurs plausibles : un interrupteur ne connaît que 0 et 1, et tous ne se déclarent pas.
                let now = self.controller.getParamNormalized(p.id);
                let v = if now == 0.0 { 1.0 } else if now == 1.0 { 0.0 } else { now * 0.95 };
                self.controller.setParamNormalized(p.id, v);
                put(&self.edits, p.id, v);
            }
        }
    }
}
