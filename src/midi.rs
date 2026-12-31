//! Appareils MIDI : boutons reçus, et couleurs renvoyées aux Launchpad de Novation.
//!
//! Tout se passe dans un fil à part, qui surveille aussi les branchements. Les messages des
//! Launchpad viennent des « Programmer's Reference » de Novation.

use crate::command::MidiKind;
use crate::model::Pad;
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Couleur voulue pour chaque bouton, de 0 à 255.
pub type Lights = BTreeMap<Pad, [u8; 3]>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model {
    /// Launchpad, Launchpad S et premier Mini : rouge et vert seulement.
    Old,
    Mk2,
    Pro,
    X,
    Mini3,
    Pro3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    /// Faux : pris par un autre logiciel.
    pub open: bool,
    /// Ses boutons prennent la couleur des cartouches.
    pub lights: bool,
}

/// Modèle de Launchpad d'après le nom du port ; rien pour un autre appareil.
pub fn model(port: &str) -> Option<Model> {
    let n = port.to_lowercase();
    let has = |s: &str| n.contains(s);
    Some(if has("lpminimk3") || has("launchpad mini mk3") {
        Model::Mini3
    } else if has("lppromk3") || has("launchpad pro mk3") {
        Model::Pro3
    } else if has("lpx") || has("launchpad x") {
        Model::X
    } else if has("launchpad mk2") {
        Model::Mk2
    } else if has("launchpad pro") {
        Model::Pro
    } else if has("launchpad") {
        Model::Old
    } else {
        return None;
    })
}

/// Windows ajoute « 2- » devant le nom d'un appareil branché sur une autre prise.
fn clean(port: &str) -> String {
    let (head, tail) = port.split_once("- ").unwrap_or(("", port));
    let digits = !head.is_empty() && head.chars().all(|c| c.is_ascii_digit());
    if digits { tail.to_string() } else if let Some((a, b)) = port.split_once('(') { format!("{a}({}", clean(b)) } else { port.to_string() }
}

/// Nom lisible : « Launchpad Mini MK3 », ou celui du port.
pub fn device_name(port: &str) -> String {
    let (port, k) = twin(port);
    if k > 1 {
        return format!("{}{TWIN}{k}", device_name(port));
    }
    match model(port) {
        Some(Model::Mini3) => "Launchpad Mini MK3".into(),
        Some(Model::Pro3) => "Launchpad Pro MK3".into(),
        Some(Model::X) => "Launchpad X".into(),
        Some(Model::Mk2) => "Launchpad MK2".into(),
        Some(Model::Pro) => "Launchpad Pro".into(),
        _ => port.split_once('(').map_or(port, |p| p.1.trim_end_matches(')')).to_string(),
    }
}

/// Appareils identiques : le premier garde son nom, les suivants prennent « #2 », « #3 »...
const TWIN: &str = " #";

/// Nom sans son numéro, et ce numéro : 1 pour le premier.
fn twin(name: &str) -> (&str, u32) {
    name.rsplit_once(TWIN).and_then(|(n, k)| Some((n, k.parse().ok()?))).unwrap_or((name, 1))
}

/// Noms de ces ports, dans leur ordre. `kept` : ceux déjà donnés à un port ouvert, qui ne changent pas tant qu'il reste branché.
fn names(ports: &[(String, String)], kept: &HashMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = ports.iter().map(|(key, _)| kept.get(key).cloned().unwrap_or_default()).collect();
    // « 2- X » vient après « X », quel que soit l'ordre où Windows les donne.
    let mut order: Vec<usize> = (0..ports.len()).filter(|i| out[*i].is_empty()).collect();
    order.sort_by_key(|i| (ports[*i].1.len(), ports[*i].1.clone(), ports[*i].0.clone()));
    for i in order {
        let base = clean(&ports[i].1);
        let free = (1..).map(|k| if k == 1 { base.clone() } else { format!("{base}{TWIN}{k}") }).find(|n| !out.contains(n));
        out[i] = free.unwrap_or(base);
    }
    out
}

/// Bouton appuyé : note jouée, commande qui passe la moitié de sa course, ou programme choisi.
fn press(last: &mut HashMap<(u8, u8), u8>, m: &[u8]) -> Option<(u8, u8)> {
    let (st, num) = (*m.first()?, *m.get(1)?);
    let val = m.get(2).copied().unwrap_or(0);
    match st & 0xF0 {
        0x90 if val > 0 => Some((st, num)),
        // Un curseur envoie toute sa course : un seul appui en montant.
        0xB0 => {
            // La position d'un curseur n'est connue qu'à son premier message. Un bouton, lui, envoie d'emblée sa pleine valeur.
            let was = last.insert((st, num), val).unwrap_or(if val == 127 { 0 } else { 127 });
            (was < 64 && val >= 64).then_some((st, num))
        }
        0xC0 => Some((st, num)),
        _ => None,
    }
}

impl Model {
    /// Messages qui confient les boutons au programme, ou les rendent à l'appareil.
    fn mode(self, on: bool) -> Vec<Vec<u8>> {
        let sysex = |b: &[u8]| [&[0xF0, 0x00, 0x20, 0x29, 0x02], b, &[0xF7]].concat();
        match self {
            // Remise à zéro : tout s'éteint, disposition en grille.
            Model::Old => vec![vec![0xB0, 0, 0]],
            Model::Mk2 => vec![sysex(&[0x18, 0x22, 0])],
            Model::Pro => vec![sysex(&[0x10, 0x2C, if on { 3 } else { 0 }])],
            Model::X => vec![sysex(&[0x0C, 0x0E, on as u8])],
            Model::Mini3 => vec![sysex(&[0x0D, 0x0E, on as u8])],
            Model::Pro3 => vec![sysex(&[0x0E, 0, if on { 0x11 } else { 0 }, 0, 0])],
        }
    }

    /// Boutons à éteindre à la connexion.
    fn all(self) -> Vec<(u8, u8)> {
        let grid = |rows: u8, cols: u8| (1..=rows).flat_map(move |r| (1..=cols).map(move |c| (0x90, r * 10 + c)));
        match self {
            Model::Old => vec![],
            Model::Mk2 => grid(8, 9).chain((104..=111).map(|n| (0xB0, n))).collect(),
            Model::X | Model::Mini3 => grid(9, 9).collect(),
            Model::Pro | Model::Pro3 => grid(8, 8).collect(),
        }
    }

    /// Messages qui donnent leur couleur à des boutons (état, numéro, couleur).
    fn paint(self, pads: &[(u8, u8, [u8; 3])]) -> Vec<Vec<u8>> {
        let (id, cmd, max) = match self {
            Model::Old => {
                return pads
                    .iter()
                    .map(|(st, n, [r, g, b])| {
                        // Pas de bleu : il passe en vert, pour ne jamais laisser un bouton éteint.
                        let lvl = |v: u8| (v as u16 * 3).div_ceil(255) as u8;
                        vec![*st, *n, lvl(*r) | 12 | lvl((*g).max(*b)) << 4]
                    })
                    .collect()
            }
            Model::Mk2 => (0x18, 0x0B, 63),
            Model::Pro => (0x10, 0x0B, 63),
            Model::X => (0x0C, 3, 127),
            Model::Mini3 => (0x0D, 3, 127),
            Model::Pro3 => (0x0E, 3, 127),
        };
        pads.chunks(64)
            .map(|ch| {
                let mut m = vec![0xF0, 0x00, 0x20, 0x29, 0x02, id, cmd];
                for (_, n, rgb) in ch {
                    if max == 127 {
                        m.push(3);
                    }
                    m.push(*n);
                    m.extend(rgb.iter().map(|v| (*v as u16 * max / 255) as u8));
                }
                m.push(0xF7);
                m
            })
            .collect()
    }
}

type Conn = Arc<Mutex<MidiOutputConnection>>;

/// Sorties gardées ouvertes pour les couleurs : Windows n'en permet pas une deuxième, les actions MIDI passent par elles.
static OPEN: Mutex<Vec<(String, Conn)>> = Mutex::new(vec![]);

impl Drop for Out {
    fn drop(&mut self) {
        if let Ok(mut l) = OPEN.lock() {
            l.retain(|x| !Arc::ptr_eq(&x.1, &self.conn));
        }
    }
}

struct Out {
    key: String,
    /// Nom donné par `names`.
    name: String,
    model: Model,
    conn: Conn,
    sent: HashMap<(u8, u8), [u8; 3]>,
}

impl Out {
    fn send(&mut self, msgs: Vec<Vec<u8>>) -> bool {
        self.conn.lock().is_ok_and(|mut c| msgs.iter().all(|m| c.send(m).is_ok()))
    }
    /// N'envoie que ce qui change. Faux si l'appareil ne répond plus.
    fn sync(&mut self, lights: &Lights) -> bool {
        let mut want: HashMap<(u8, u8), [u8; 3]> = self.sent.keys().map(|k| (*k, [0; 3])).collect();
        want.extend(lights.iter().filter(|(p, _)| model(&p.device) == Some(self.model) && twin(&p.device).1 == twin(&self.name).1).map(|(p, c)| ((p.status, p.num), *c)));
        let new: Vec<_> = want.into_iter().filter(|(k, c)| self.sent.get(k) != Some(c)).map(|((s, n), c)| (s, n, c)).collect();
        self.sent.extend(new.iter().map(|(s, n, c)| ((*s, *n), *c)));
        new.is_empty() || self.send(self.model.paint(&new))
    }
}

fn run(orders: Receiver<Lights>, hits: Sender<Pad>, devices: Arc<Mutex<Vec<Device>>>) {
    let mut ins: Vec<In> = vec![];
    let mut outs: Vec<Out> = vec![];
    let mut lights = Lights::new();
    let mut scanned: Option<Instant> = None;
    loop {
        if scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            scan(&mut ins, &mut outs, &hits, &devices);
            outs.retain_mut(|o| o.sync(&lights));
            scanned = Some(Instant::now());
        }
        match orders.recv_timeout(Duration::from_millis(500)) {
            Ok(l) => {
                lights = orders.try_iter().last().unwrap_or(l);
                outs.retain_mut(|o| o.sync(&lights));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    for o in outs.iter_mut() {
        o.sync(&Lights::new());
        o.send(o.model.mode(false));
    }
    if let Ok(mut d) = devices.lock() {
        d.clear();
    }
}

/// Entrée ouverte : son port, sa liaison et son nom.
type In = (String, MidiInputConnection<HashMap<(u8, u8), u8>>, String);

fn scan(ins: &mut Vec<In>, outs: &mut Vec<Out>, hits: &Sender<Pad>, devices: &Mutex<Vec<Device>>) {
    let (Ok(input), Ok(output)) = (MidiInput::new("RT One"), MidiOutput::new("RT One")) else { return };
    let mut found = vec![];
    let ports: Vec<_> = input.ports().into_iter().filter_map(|p| Some((input.port_name(&p).ok()?, p))).collect();
    let key = |id: String, name: &str| format!("{id}|{name}");
    ins.retain(|(k, ..)| ports.iter().any(|(n, p)| key(p.id(), n) == *k));
    let kept = ins.iter().map(|i| (i.0.clone(), i.2.clone())).collect();
    let given = names(&ports.iter().map(|(n, p)| (key(p.id(), n), n.clone())).collect::<Vec<_>>(), &kept);
    for ((name, p), device) in ports.iter().zip(given) {
        let k = key(p.id(), name);
        if !ins.iter().any(|i| i.0 == k) {
            let Ok(mut one) = MidiInput::new("RT One") else { continue };
            one.ignore(Ignore::All);
            let (tx, dev) = (hits.clone(), device.clone());
            let cb = move |_: u64, m: &[u8], last: &mut HashMap<(u8, u8), u8>| {
                if let Some((status, num)) = press(last, m) {
                    let _ = tx.send(Pad { device: dev.clone(), status, num });
                }
            };
            if let Ok(c) = one.connect(p, "RT One", cb, HashMap::new()) {
                ins.push((k.clone(), c, device.clone()));
            }
        }
        found.push(Device { open: ins.iter().any(|i| i.0 == k), lights: false, name: device });
    }

    // Les couleurs vont à toutes les sorties d'un Launchpad : selon le modèle, l'une ou l'autre les prend.
    let ports: Vec<_> = output.ports().into_iter().filter_map(|p| Some((output.port_name(&p).ok()?, p))).collect();
    outs.retain(|o| ports.iter().any(|(n, p)| key(p.id(), n) == o.key));
    let mut fresh = vec![];
    let kept = outs.iter().map(|o| (o.key.clone(), o.name.clone())).collect();
    let given = names(&ports.iter().map(|(n, p)| (key(p.id(), n), n.clone())).collect::<Vec<_>>(), &kept);
    for ((name, p), given) in ports.iter().zip(given) {
        let (k, Some(model)) = (key(p.id(), name), model(name)) else { continue };
        if outs.iter().any(|o| o.key == k) {
            continue;
        }
        let Ok(one) = MidiOutput::new("RT One") else { continue };
        if let Ok(conn) = one.connect(p, "RT One") {
            let conn = Arc::new(Mutex::new(conn));
            if let Ok(mut l) = OPEN.lock() {
                l.push((given.clone(), conn.clone()));
            }
            // Une valeur impossible : le premier envoi éteint tout ce qui n'a pas de couleur.
            fresh.push(Out { key: k, name: given, model, conn, sent: model.all().into_iter().map(|k| (k, [1, 0, 1])).collect() });
        }
    }
    fresh.retain_mut(|o| o.send(o.model.mode(true)));
    if !fresh.is_empty() {
        // Le temps que l'appareil change de mode.
        std::thread::sleep(Duration::from_millis(100));
        outs.append(&mut fresh);
    }
    for d in found.iter_mut() {
        d.lights = model(&d.name).is_some_and(|m| outs.iter().any(|o| o.model == m && twin(&o.name).1 == twin(&d.name).1));
    }
    if let Ok(mut d) = devices.lock() {
        *d = found;
    }
}

type Sending = (String, Vec<Vec<u8>>, Sender<String>);

/// Messages d'une action. Une note brève en donne deux : appuyée, puis relâchée.
pub fn message(kind: MidiKind, channel: u8, num: u8, value: u8) -> Vec<Vec<u8>> {
    let (c, n, v) = (channel.clamp(1, 16) - 1, num.min(127), value.min(127));
    match kind {
        MidiKind::Pulse => vec![vec![0x90 | c, n, v], vec![0x80 | c, n, 0]],
        MidiKind::NoteOn => vec![vec![0x90 | c, n, v]],
        MidiKind::NoteOff => vec![vec![0x80 | c, n, 0]],
        MidiKind::Control => vec![vec![0xB0 | c, n, v]],
        MidiKind::Program => vec![vec![0xC0 | c, n]],
    }
}

/// Envoie des messages à un appareil, l'un après l'autre et sans bloquer. `told` reçoit l'échec éventuel.
pub fn send(device: String, msgs: Vec<Vec<u8>>, told: Sender<String>) {
    static TX: OnceLock<Mutex<Sender<Sending>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<Sending>();
        std::thread::spawn(move || {
            for (device, msgs, told) in rx {
                if let Err(e) = send_now(&device, &msgs) {
                    let m = tf!("Signal MIDI non envoyé à {device} : {e}");
                    crate::logger::log("ERROR", &m);
                    let _ = told.send(m);
                }
            }
        });
        Mutex::new(tx)
    });
    if let Ok(t) = tx.lock() {
        let _ = t.send((device, msgs, told));
    }
}

/// Sorties branchées, avec leur nom.
fn named(out: &MidiOutput) -> Vec<(String, midir::MidiOutputPort)> {
    let ports: Vec<_> = out.ports().into_iter().filter_map(|p| Some((out.port_name(&p).ok()?, p))).collect();
    let given = names(&ports.iter().map(|(n, p)| (format!("{}|{n}", p.id()), n.clone())).collect::<Vec<_>>(), &HashMap::new());
    given.into_iter().zip(ports).map(|(n, (_, p))| (n, p)).collect()
}

fn send_now(device: &str, msgs: &[Vec<u8>]) -> Result<(), String> {
    let held = OPEN.lock().ok().and_then(|l| l.iter().find(|x| x.0 == device).map(|x| x.1.clone()));
    if let Some(c) = held {
        return play(msgs, |m| c.lock().is_ok_and(|mut c| c.send(m).is_ok()));
    }
    let out = MidiOutput::new("RT One").map_err(|e| e.to_string())?;
    let port = named(&out).into_iter().find(|p| p.0 == device).ok_or(t!("appareil débranché"))?.1;
    let mut conn = out.connect(&port, "RT One").map_err(|_| t!("appareil pris par un autre logiciel"))?;
    play(msgs, |m| conn.send(m).is_ok())
}

/// Les messages l'un après l'autre : une note brève reste appuyée 150 ms.
fn play(msgs: &[Vec<u8>], mut send: impl FnMut(&[u8]) -> bool) -> Result<(), String> {
    for (i, m) in msgs.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(150));
        }
        if !send(m) {
            return Err(t!("l'appareil ne répond pas").into());
        }
    }
    // Certains pilotes perdent un message si on referme aussitôt.
    std::thread::sleep(Duration::from_millis(30));
    Ok(())
}

/// Appareils à qui envoyer un signal. La liste est relue en arrière-plan, toutes les quelques secondes.
pub fn outputs() -> Vec<String> {
    static LIST: Mutex<(Vec<String>, Option<Instant>)> = Mutex::new((vec![], None));
    let Ok(mut l) = LIST.lock() else { return vec![] };
    if l.1.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
        l.1 = Some(Instant::now());
        std::thread::spawn(|| {
            let Ok(out) = MidiOutput::new("RT One") else { return };
            let names = named(&out).into_iter().map(|p| p.0).collect();
            if let Ok(mut l) = LIST.lock() {
                l.0 = names;
            }
        });
    }
    l.0.clone()
}

/// Liaison avec les appareils. Rien n'est ouvert tant que `run` ne le demande pas : sous Windows, un
/// appareil peut être refusé aux autres logiciels pendant ce temps.
#[derive(Default)]
pub struct Midi {
    link: Option<Link>,
    sent: Option<Lights>,
}

struct Link {
    orders: Sender<Lights>,
    hits: Receiver<Pad>,
    devices: Arc<Mutex<Vec<Device>>>,
    ended: Receiver<()>,
}

impl Midi {
    pub fn run(&mut self, on: bool) {
        if on == self.link.is_some() {
            return;
        }
        self.sent = None;
        self.link = on.then(|| {
            let (orders, rx) = channel();
            let (tx, hits) = channel();
            let (end, ended) = channel();
            let devices = Arc::new(Mutex::new(vec![]));
            let d = devices.clone();
            std::thread::spawn(move || {
                run(rx, tx, d);
                let _ = end.send(());
            });
            Link { orders, hits, devices, ended }
        });
    }
    pub fn hits(&self) -> Vec<Pad> {
        self.link.as_ref().map_or(vec![], |l| l.hits.try_iter().collect())
    }
    pub fn devices(&self) -> Vec<Device> {
        self.link.as_ref().and_then(|l| l.devices.lock().ok().map(|d| d.clone())).unwrap_or_default()
    }
    pub fn show(&mut self, lights: Lights) {
        if let Some(l) = &self.link {
            if self.sent.as_ref() != Some(&lights) {
                let _ = l.orders.send(lights.clone());
                self.sent = Some(lights);
            }
        }
    }
}

impl Drop for Midi {
    /// Rend les Launchpad à leur mode normal avant que le programme ne se ferme.
    fn drop(&mut self) {
        if let Some(l) = self.link.take() {
            drop(l.orders);
            let _ = l.ended.recv_timeout(Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deux appareils du même modèle ont chacun leur nom, et le gardent quand l'autre est débranché.
    #[test]
    fn appareils_identiques() {
        let ports = |l: &[&str]| l.iter().enumerate().map(|(i, n)| (format!("{i}|{n}"), n.to_string())).collect::<Vec<_>>();
        let none = HashMap::new();
        assert_eq!(names(&ports(&["2- LPMiniMK3 MIDI", "LPMiniMK3 MIDI", "nanoKONTROL"]), &none), ["LPMiniMK3 MIDI #2", "LPMiniMK3 MIDI", "nanoKONTROL"]);
        // Deux prises d'un même appareil n'ont pas le même nom.
        assert_eq!(names(&ports(&["LPMiniMK3 MIDI", "MIDIIN2 (LPMiniMK3 MIDI)", "MIDIIN2 (2- LPMiniMK3 MIDI)"]), &none), ["LPMiniMK3 MIDI", "MIDIIN2 (LPMiniMK3 MIDI)", "MIDIIN2 (LPMiniMK3 MIDI) #2"]);
        // Seul restant, le deuxième garde son nom ; rebranché, l'autre reprend le sien.
        let kept = HashMap::from([("0|2- LPX".to_string(), "LPX #2".to_string())]);
        assert_eq!(names(&ports(&["2- LPX"]), &kept), ["LPX #2"]);
        assert_eq!(names(&ports(&["2- LPX", "LPX"]), &kept), ["LPX #2", "LPX"]);
        // Branché seul au démarrage, il garde ses boutons même sur une autre prise.
        assert_eq!(names(&ports(&["3- LPX"]), &none), ["LPX"]);
        assert_eq!((device_name("LPMiniMK3 MIDI #2").as_str(), model("LPMiniMK3 MIDI #2"), twin("Clavier #a")), ("Launchpad Mini MK3 #2", Some(Model::Mini3), ("Clavier #a", 1)));
    }

    #[test]
    fn signaux_envoyes() {
        assert_eq!(message(MidiKind::Pulse, 1, 60, 127), [vec![0x90, 60, 127], vec![0x80, 60, 0]]);
        assert_eq!(message(MidiKind::Control, 16, 7, 200), [[0xBF, 7, 127]]);
        assert_eq!(message(MidiKind::Program, 0, 5, 9), [[0xC0, 5]]);
    }

    #[test]
    fn appuis_midi() {
        let mut l = HashMap::new();
        assert_eq!(press(&mut l, &[0x91, 36, 100]), Some((0x91, 36)));
        // Relâché, sous ses deux formes.
        assert_eq!(press(&mut l, &[0x91, 36, 0]), None);
        assert_eq!(press(&mut l, &[0x81, 36, 64]), None);
        // Un curseur monté puis descendu ne compte qu'une fois.
        let n = (0..=127).chain((0..127).rev()).filter(|v| press(&mut l, &[0xB0, 7, *v]).is_some()).count();
        assert_eq!(n, 1);
        assert_eq!(press(&mut l, &[0xF8]), None);
    }

    #[test]
    fn noms_des_appareils() {
        for (port, m) in [
            ("LPMiniMK3 MIDI", Some(Model::Mini3)),
            ("MIDIIN2 (LPMiniMK3 MIDI)", Some(Model::Mini3)),
            ("Launchpad Pro MK3", Some(Model::Pro3)),
            ("LPX MIDI", Some(Model::X)),
            ("Launchpad MK2", Some(Model::Mk2)),
            ("Launchpad Pro", Some(Model::Pro)),
            ("Launchpad S", Some(Model::Old)),
            ("nanoPAD2", None),
        ] {
            assert_eq!(model(port), m, "{port}");
        }
        assert_eq!(clean("3- LPMiniMK3 MIDI"), "LPMiniMK3 MIDI");
        assert_eq!(clean("MIDIIN2 (2- LPMiniMK3 MIDI)"), "MIDIIN2 (LPMiniMK3 MIDI)");
        assert_eq!(clean("Casio - piano"), "Casio - piano");
        assert_eq!(device_name("MIDIIN2 (nanoPAD2)"), "nanoPAD2");
    }

    #[test]
    fn couleurs_launchpad() {
        let p = [(0x90, 11, [255, 0, 128])];
        assert_eq!(Model::Mini3.paint(&p), [vec![0xF0, 0, 0x20, 0x29, 2, 0x0D, 3, 3, 11, 127, 0, 63, 0xF7]]);
        assert_eq!(Model::Mk2.paint(&p), [vec![0xF0, 0, 0x20, 0x29, 2, 0x18, 0x0B, 11, 63, 0, 31, 0xF7]]);
        assert_eq!(Model::Old.paint(&[(0x90, 5, [255, 0, 0]), (0xB0, 104, [0, 0, 255]), (0x90, 6, [0; 3])]), [vec![0x90, 5, 15], vec![0xB0, 104, 60], vec![0x90, 6, 12]]);
        assert_eq!(Model::Mini3.mode(true), [vec![0xF0, 0, 0x20, 0x29, 2, 0x0D, 0x0E, 1, 0xF7]]);
        // Rien d'invalide dans un message système.
        let all: Vec<_> = Model::X.all().into_iter().map(|(s, n)| (s, n, [255; 3])).collect();
        for m in Model::X.paint(&all) {
            assert!(m[1..m.len() - 1].iter().all(|b| *b < 128));
        }
    }

    /// Le Launchpad Mini MK3 branché dit-il qu'il est passé sous le contrôle du programme, puis rendu ?
    #[test]
    #[ignore]
    fn launchpad_repond() {
        let (tx, rx) = channel();
        let input = MidiInput::new("essai").unwrap();
        let ports = input.ports();
        let p = ports.iter().rev().find(|p| input.port_name(p).is_ok_and(|n| model(&n) == Some(Model::Mini3))).expect("pas de Mini MK3");
        let _in = MidiInput::new("essai").unwrap().connect(p, "essai", move |_, m, _| drop(tx.send(m.to_vec())), ()).unwrap();
        let ask = || {
            for o in MidiOutput::new("essai").unwrap().ports() {
                let out = MidiOutput::new("essai").unwrap();
                if out.port_name(&o).is_ok_and(|n| model(&n) == Some(Model::Mini3)) {
                    if let Ok(mut c) = out.connect(&o, "essai") {
                        let _ = c.send(&[0xF0, 0, 0x20, 0x29, 2, 0x0D, 0x0E, 0xF7]);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(300));
            rx.try_iter().filter(|m| m.len() == 9 && m[6] == 0x0E).last().map(|m| m[7])
        };
        let before = ask();
        let mut m = Midi::default();
        m.run(true);
        std::thread::sleep(Duration::from_millis(800));
        let during = ask();
        drop(m);
        let after = ask();
        println!("avant {before:?}, pendant {during:?}, après {after:?}");
        assert_eq!((during, after), (Some(1), Some(0)));
    }

    /// Parcourt les couleurs sur les Launchpad branchés : `cargo test launchpad_branche -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn launchpad_branche() {
        let mut m = Midi::default();
        m.run(true);
        std::thread::sleep(Duration::from_millis(800));
        let list = m.devices();
        println!("{list:#?}");
        let d = list.iter().rev().find(|d| d.lights).expect("aucun Launchpad libre").name.clone();
        for k in 0..12u8 {
            let c = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255; 3]];
            m.show((0..64u8).filter(|i| k % 2 == 0 || i % 8 != 0).map(|i| (Pad { device: d.clone(), status: 0x90, num: (i / 8 + 1) * 10 + i % 8 + 1 }, c[(i / 2 % 4) as usize])).collect());
            std::thread::sleep(Duration::from_millis(250));
        }
        println!("reçu : {:?}", m.hits());
        assert!(m.devices().iter().any(|d| d.lights), "un envoi a été refusé");
    }
}
