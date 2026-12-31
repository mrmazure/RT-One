//! Bases de chansons d'autres logiciels de radio : RadioDJ, SAM Broadcaster, Rivendell, AzuraCast, RadioBOSS, mAirList.
//!
//! Le fichier est reconnu à son contenu (tables, colonnes, balises), pas à son nom.

use crate::csv_io::{decode_bytes, parse_csv_rows, parse_date_iso, parse_datetime_ts};
use crate::model::{real_language, Jingle, Marks, Song};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Soft {
    RadioDj,
    Sam,
    Rivendell,
    AzuraCast,
    RadioBoss,
    MAirList,
}

impl Soft {
    pub const ALL: [Soft; 6] = [Soft::AzuraCast, Soft::MAirList, Soft::RadioBoss, Soft::RadioDj, Soft::Rivendell, Soft::Sam];

    pub fn name(self) -> &'static str {
        match self {
            Soft::RadioDj => "RadioDJ",
            Soft::Sam => "SAM Broadcaster",
            Soft::Rivendell => "Rivendell",
            Soft::AzuraCast => "AzuraCast",
            Soft::RadioBoss => "RadioBOSS",
            Soft::MAirList => "mAirList",
        }
    }

    /// Le fichier à donner.
    pub fn help(self) -> &'static str {
        match self {
            Soft::RadioDj => t!("La sauvegarde de la base (.sql) : dans l'outil de base de données de RadioDJ, ou avec HeidiSQL ou mysqldump."),
            Soft::Sam => t!("Un export de la base MySQL (.sql), avec les tables songlist, category et categorylist. Une base Firebird (.fdb) ne se lit pas."),
            Soft::Rivendell => t!("Un export de la base MySQL ou MariaDB (.sql), avec les tables CART et CUTS."),
            Soft::AzuraCast => t!("L'export CSV de la liste des fichiers musicaux, la réponse de l'API (.json) ou un export de la base (.sql)."),
            Soft::RadioBoss => t!("Le fichier Tracks.db de RadioBOSS, ou un export XML."),
            Soft::MAirList => t!("La base locale (.mldb), un export de la base (.sql), une playlist (.mlp) ou les fichiers .mmd rangés à côté des chansons."),
        }
    }

    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Soft::RadioDj | Soft::Sam | Soft::Rivendell => &["sql", "sqlite", "db", "txt"],
            Soft::AzuraCast => &["csv", "json", "sql", "sqlite", "db"],
            Soft::RadioBoss => &["db", "xml", "sql", "sqlite"],
            Soft::MAirList => &["mldb", "mlp", "mmd", "sql", "xml", "db", "sqlite"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Song,
    Jingle,
    Ad,
    Other,
}

/// Ce qu'un fichier contient, prêt à entrer dans la base. Une appréciation ou un poids à zéro : l'autre logiciel ne le dit pas.
#[derive(Debug)]
pub struct Found {
    pub soft: Soft,
    pub songs: Vec<Song>,
    pub jingles: Vec<Jingle>,
    /// Publicités et autres (voix, flux, infos), laissées de côté.
    pub ads: usize,
    pub others: usize,
    /// Fichiers audio trouvés à l'endroit indiqué, chansons et jingles.
    pub present: usize,
}

/// Points de mix tels que l'autre logiciel les donne, en secondes depuis le début du fichier ; les fondus sont des durées.
#[derive(Default)]
struct Cue {
    start: Option<f64>,
    intro: Option<f64>,
    hook_in: Option<f64>,
    hook_out: Option<f64>,
    outro: Option<f64>,
    /// La chanson suivante part.
    next: Option<f64>,
    /// Plus de son.
    end: Option<f64>,
    fade_in: Option<f64>,
    fade_out: Option<f64>,
}

struct Track {
    kind: Kind,
    song: Song,
    cue: Cue,
    /// Catégories, dossiers ou playlists.
    groups: Vec<String>,
}

fn blank() -> Song {
    Song { genre: String::new(), language: String::new(), year: 0, rating: 0, weight: 0, ..Default::default() }
}

/// Nombre au début du texte : « 0,45 », « 118.0 », « 2.4 dB ».
fn num(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let end = s.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*i == 0 && matches!(c, '-' | '+')))).map_or(s.len(), |(i, _)| i);
    s[..end].parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Secondes, ou « 03:04 », « 1:02:03.5 ».
fn secs(s: &str) -> Option<f64> {
    if !s.contains(':') {
        return num(s);
    }
    s.split(':').try_fold(0.0, |a, p| Some(a * 60.0 + num(p)?))
}

fn year(s: &str) -> i32 {
    let d: String = s.trim().chars().take_while(|c| c.is_ascii_digit()).take(4).collect();
    // 1900 : valeur de RadioDJ quand l'année n'est pas connue.
    d.parse().ok().filter(|y| (1901..=2100).contains(y)).unwrap_or(0)
}

/// Date de RadioDJ et de SAM : le 1er janvier 2002 veut dire « jamais ».
fn when(s: &str) -> i64 {
    if s.starts_with("2002-01-01") { 0 } else { parse_datetime_ts(s.split('.').next().unwrap_or("")) }
}

fn day(s: &str) -> String {
    if s.starts_with("2002-01-01") { String::new() } else { parse_date_iso(s.get(..10).unwrap_or("")) }
}

fn language(s: &str) -> String {
    let s = s.trim();
    let known = match s.to_lowercase().as_str() {
        "not set" | "unknown" | "none" | "-" => "",
        "french" | "fr" => "Français",
        "english" | "en" => "Anglais",
        "spanish" | "es" => "Espagnol",
        "italian" | "it" => "Italien",
        "german" | "deutsch" | "de" => "Allemand",
        "portuguese" | "pt" => "Portugais",
        _ if real_language(s) => s,
        _ => "",
    };
    known.to_string()
}

/// Un poids sur 100, sur 10. Zéro est gardé pour « inconnu ».
fn weight(s: &str) -> u8 {
    num(s).map_or(0, |v| (v / 10.0).round().clamp(1.0, 10.0) as u8)
}

fn stars(v: f64, max: f64) -> u8 {
    if v <= 0.0 { 0 } else { (v * 10.0 / max).round().clamp(1.0, 10.0) as u8 }
}

/// Un logiciel qui ne dit pas ce qu'est un fichier : on le sait par son genre, son groupe ou son dossier, s'il porte un de ces noms.
fn guess(genre: &str, groups: &[String], path: &str) -> Kind {
    const JINGLES: [&str; 12] = ["jingle", "jingles", "sweeper", "sweepers", "liner", "liners", "habillage", "station id", "station ids", "top horaire", "tops horaires", "virgules"];
    const ADS: [&str; 13] = ["pub", "pubs", "publicite", "publicites", "ads", "spot", "spots", "spots locaux", "commercial", "commercials", "advertising", "adverts", "traffic"];
    let plain = |s: &str| crate::width::fold(s.trim()).replace(['é', 'è'], "e");
    let mut dirs: Vec<&str> = path.split(['/', '\\']).collect();
    dirs.pop();
    let names: Vec<String> = std::iter::once(genre).chain(groups.iter().map(|g| g.as_str())).chain(dirs).map(plain).collect();
    let is = |l: &[&str]| names.iter().any(|n| l.contains(&n.as_str()));
    if is(&ADS) {
        Kind::Ad
    } else if is(&JINGLES) {
        Kind::Jingle
    } else {
        Kind::Song
    }
}

// ---------------------------------------------------------------- tables

#[derive(Default)]
struct Table {
    cols: HashMap<String, usize>,
    rows: Vec<Vec<Option<String>>>,
}

impl Table {
    fn col(&mut self, name: &str) -> usize {
        let n = self.cols.len();
        *self.cols.entry(name.to_lowercase()).or_insert(n)
    }
    fn has(&self, name: &str) -> bool {
        self.cols.contains_key(name)
    }
    fn iter(&self) -> impl Iterator<Item = Row<'_>> {
        self.rows.iter().map(|r| Row { t: self, r })
    }
}

#[derive(Clone, Copy)]
struct Row<'a> {
    t: &'a Table,
    r: &'a [Option<String>],
}

impl<'a> Row<'a> {
    fn get(&self, name: &str) -> &'a str {
        self.t.cols.get(name).and_then(|i| self.r.get(*i)).and_then(|v| v.as_deref()).unwrap_or("").trim()
    }
    fn text(&self, name: &str) -> String {
        self.get(name).to_string()
    }
}

type Tables = HashMap<String, Table>;

/// Les seules tables lues ; un journal de diffusion peut en contenir des millions de lignes.
const WANTED: [&str; 18] = [
    "songs", "subcategory", "genre", "songlist", "category", "categorylist", "cart", "cuts", "station_media", "station_playlists",
    "station_playlist_media", "tracks2", "taginfo", "items", "item_attributes", "item_markers", "folders", "item_folders",
];

fn sqlite(path: &Path) -> Result<Tables, String> {
    use rusqlite::{types::ValueRef, Connection, OpenFlags};
    let err = |e: rusqlite::Error| e.to_string();
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(err)?;
    c.busy_timeout(std::time::Duration::from_secs(5)).map_err(err)?;
    let names: Vec<String> = {
        let mut q = c.prepare("SELECT name FROM sqlite_master WHERE type IN ('table','view')").map_err(err)?;
        let l = q.query_map([], |r| r.get(0)).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
        l
    };
    let mut out = Tables::new();
    for n in names.iter().filter(|n| WANTED.contains(&n.to_lowercase().as_str())) {
        let mut q = c.prepare(&format!("SELECT * FROM \"{}\"", n.replace('"', "\"\""))).map_err(err)?;
        let mut t = Table::default();
        let at: Vec<usize> = q.column_names().map(|c| t.col(c)).collect();
        let mut rows = q.query([]).map_err(err)?;
        while let Some(r) = rows.next().map_err(err)? {
            let mut line = vec![None; t.cols.len()];
            for (i, to) in at.iter().enumerate() {
                line[*to] = match r.get_ref(i).map_err(err)? {
                    ValueRef::Null => None,
                    ValueRef::Integer(v) => Some(v.to_string()),
                    // « 165.0 », et pas « 165 » : mAirList change d'unité selon que le nombre est entier ou non.
                    ValueRef::Real(v) => Some(format!("{v:?}")),
                    ValueRef::Text(b) | ValueRef::Blob(b) => Some(decode_bytes(b)),
                };
            }
            t.rows.push(line);
        }
        out.insert(n.to_lowercase(), t);
    }
    Ok(out)
}

/// Lecture d'un export SQL : MySQL et MariaDB (mysqldump, HeidiSQL, phpMyAdmin), PostgreSQL et SQLite.
struct Sql<'a> {
    b: &'a [u8],
    i: usize,
    /// `\` échappe le caractère suivant (MySQL).
    esc: bool,
}

impl<'a> Sql<'a> {
    fn peek(&self) -> u8 {
        self.b.get(self.i).copied().unwrap_or(0)
    }

    fn to(&mut self, end: &[u8]) {
        self.i = self.b[self.i.min(self.b.len())..].windows(end.len()).position(|w| w == end).map_or(self.b.len(), |p| self.i + p + end.len());
    }

    /// Passe les blancs et les commentaires.
    fn ws(&mut self) {
        loop {
            let rest = &self.b[self.i.min(self.b.len())..];
            if rest.first().is_some_and(|c| c.is_ascii_whitespace()) {
                self.i += 1;
            } else if rest.starts_with(b"--") || (rest.starts_with(b"#") && self.esc) {
                self.to(b"\n");
            } else if rest.starts_with(b"/*") {
                self.i += 2;
                self.to(b"*/");
            } else {
                return;
            }
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        let ok = self.peek() == c && self.i < self.b.len();
        self.i += ok as usize;
        ok
    }

    /// Texte entre guillemets ; `self.i` est sur celui qui ouvre.
    fn quoted(&mut self) -> Vec<u8> {
        let q = if self.peek() == b'[' { b']' } else { self.peek() };
        let esc = self.esc && q != b'`';
        self.i += 1;
        let mut out = vec![];
        while let Some(&c) = self.b.get(self.i) {
            self.i += 1;
            if c == b'\\' && esc {
                let n = self.peek();
                self.i += 1;
                match n {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'0' => out.push(0),
                    b'b' => out.push(8),
                    b'Z' => out.push(26),
                    b'%' | b'_' => out.extend([b'\\', n]),
                    _ => out.push(n),
                }
            } else if c == q {
                if self.peek() != q || self.i >= self.b.len() {
                    break;
                }
                out.push(q);
                self.i += 1;
            } else {
                out.push(c);
            }
        }
        out
    }

    fn word(&mut self) -> Option<String> {
        self.ws();
        if matches!(self.peek(), b'`' | b'"' | b'[') {
            return Some(decode_bytes(&self.quoted()));
        }
        let from = self.i;
        while self.b.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$') || *c >= 0x80) {
            self.i += 1;
        }
        (self.i > from).then(|| decode_bytes(&self.b[from..self.i]))
    }

    /// Nom de table, sans celui de la base.
    fn table(&mut self) -> Option<String> {
        let mut w = self.word()?;
        while self.eat(b'.') {
            w = self.word()?;
        }
        Some(w.to_lowercase())
    }

    fn keyword(&mut self, k: &str) -> bool {
        self.ws();
        let at = self.i;
        let ok = self.word().is_some_and(|w| w.eq_ignore_ascii_case(k));
        if !ok {
            self.i = at;
        }
        ok
    }

    /// Avance jusqu'à un de ces caractères, hors des textes et des parenthèses, sans le consommer.
    fn until(&mut self, stop: &[u8]) {
        let mut depth = 0i32;
        loop {
            self.ws();
            let Some(&c) = self.b.get(self.i) else { return };
            if depth == 0 && stop.contains(&c) {
                return;
            }
            match c {
                b'\'' | b'"' | b'`' => {
                    self.quoted();
                    continue;
                }
                b'(' => depth += 1,
                b')' => depth = (depth - 1).max(0),
                // Corps d'une fonction PostgreSQL : $$ ... $$
                b'$' => {
                    let tag: Vec<u8> = self.b[self.i + 1..].iter().copied().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').collect();
                    if self.b.get(self.i + 1 + tag.len()) == Some(&b'$') {
                        let tag = [b"$", &tag[..], b"$"].concat();
                        self.i += tag.len();
                        self.to(&tag);
                        continue;
                    }
                }
                _ => {}
            }
            self.i += 1;
        }
    }

    fn columns(&mut self) -> Vec<String> {
        let mut out = vec![];
        while let Some(w) = self.word() {
            out.push(w);
            self.until(b",)");
            if !self.eat(b',') {
                break;
            }
        }
        self.eat(b')');
        out
    }

    fn value(&mut self) -> Option<String> {
        self.ws();
        let from = self.i;
        let mut text: Option<Vec<u8>> = None;
        let mut depth = 0;
        loop {
            self.ws();
            let Some(&c) = self.b.get(self.i) else { break };
            match c {
                b'\'' | b'"' => {
                    let hex = self.i == from + 1 && matches!(self.b[from], b'x' | b'X');
                    let s = self.quoted();
                    text = text.or(Some(if hex { unhex(&s) } else { s }));
                    continue;
                }
                b',' | b')' if depth == 0 => break,
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            self.i += 1;
        }
        if let Some(t) = text {
            return Some(decode_bytes(&t));
        }
        let raw = self.b[from..self.i].trim_ascii();
        if raw.eq_ignore_ascii_case(b"null") {
            None
        } else if let Some(h) = raw.strip_prefix(b"0x") {
            Some(decode_bytes(&unhex(h)))
        } else {
            Some(decode_bytes(raw))
        }
    }

    fn read(mut self) -> Tables {
        const KEYS: [&str; 9] = ["primary", "key", "unique", "index", "constraint", "fulltext", "spatial", "foreign", "check"];
        let mut out = Tables::new();
        loop {
            self.ws();
            if self.i >= self.b.len() {
                return out;
            }
            let from = self.i;
            let verb = self.word().unwrap_or_default().to_lowercase();
            let mut copy = false;
            if verb == "create" && self.keyword("table") {
                if self.keyword("if") {
                    self.word();
                    self.word();
                }
                let t = self.table().filter(|t| WANTED.contains(&t.as_str()));
                if let Some(t) = t.filter(|_| self.eat(b'(')) {
                    let t = out.entry(t).or_default();
                    loop {
                        self.ws();
                        let bare = !matches!(self.peek(), b'`' | b'"' | b'[');
                        let Some(w) = self.word() else { break };
                        if !(bare && KEYS.contains(&w.to_lowercase().as_str())) {
                            t.col(&w);
                        }
                        self.until(b",)");
                        if !self.eat(b',') {
                            break;
                        }
                    }
                }
            } else if matches!(verb.as_str(), "insert" | "replace" | "copy") {
                copy = verb == "copy";
                while !copy && self.i < self.b.len() && !self.keyword("into") {
                    if self.word().is_none() {
                        break;
                    }
                }
                let name = self.table().filter(|t| WANTED.contains(&t.as_str()));
                if let Some(t) = name.map(|n| out.entry(n).or_default()) {
                    let cols = if self.eat(b'(') { self.columns() } else { vec![] };
                    let at: Option<Vec<usize>> = (!cols.is_empty()).then(|| cols.iter().map(|c| t.col(c)).collect());
                    let mut push = |vals: Vec<Option<String>>| match &at {
                        Some(at) => {
                            let mut line = vec![None; t.cols.len()];
                            at.iter().zip(vals).for_each(|(i, v)| line[*i] = v);
                            t.rows.push(line);
                        }
                        None => t.rows.push(vals),
                    };
                    if copy {
                        self.to(b"\n");
                        while self.i < self.b.len() {
                            let from = self.i;
                            self.to(b"\n");
                            let line = self.b[from..self.i].trim_ascii_end();
                            if line == b"\\." {
                                break;
                            }
                            // `trim_ascii_end` retirerait aussi une dernière colonne vide : sans effet, elle est lue comme absente.
                            push(line.split(|c| *c == b'\t').map(copied).collect());
                        }
                        continue;
                    }
                    if self.keyword("values") || self.keyword("value") {
                        while self.eat(b'(') {
                            let mut vals = vec![self.value()];
                            while self.eat(b',') {
                                vals.push(self.value());
                            }
                            self.eat(b')');
                            push(vals);
                            if !self.eat(b',') {
                                break;
                            }
                        }
                    }
                }
            }
            self.until(b";");
            self.i = (self.i + 1).max(from + 1);
            // Les données d'une table non lue suivent la commande COPY, jusqu'à « \. ».
            if copy {
                self.to(b"\n\\.");
            }
        }
    }
}

fn unhex(h: &[u8]) -> Vec<u8> {
    let d = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
    h.chunks_exact(2).map(|p| d(p[0]) * 16 + d(p[1])).collect()
}

/// Case d'une ligne COPY de PostgreSQL.
fn copied(f: &[u8]) -> Option<String> {
    if f == b"\\N" {
        return None;
    }
    let mut out = Vec::with_capacity(f.len());
    let mut it = f.iter();
    while let Some(&c) = it.next() {
        out.push(if c != b'\\' {
            c
        } else {
            match it.next() {
                Some(b'n') => b'\n',
                Some(b'r') => b'\r',
                Some(b't') => b'\t',
                Some(&n) => n,
                None => b'\\',
            }
        });
    }
    Some(decode_bytes(&out))
}

fn sql(b: &[u8]) -> Tables {
    let head = String::from_utf8_lossy(&b[..b.len().min(4000)]).to_lowercase();
    let plain = head.contains("postgresql database dump") || head.contains("pragma foreign_keys") || head.contains("begin transaction;");
    Sql { b, i: 0, esc: !plain }.read()
}

// ---------------------------------------------------------------- XML

#[derive(Default, Debug)]
struct Node {
    /// En minuscules, comme les noms des attributs.
    name: String,
    attrs: HashMap<String, String>,
    text: String,
    kids: Vec<Node>,
}

impl Node {
    fn kid(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find(|k| k.name == name)
    }
    fn text(&self, name: &str) -> &str {
        self.kid(name).map_or("", |k| k.text.trim())
    }
    fn attr(&self, name: &str) -> &str {
        self.attrs.get(name).map_or("", |s| s.trim())
    }
    fn all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        for k in &self.kids {
            if k.name == name { out.push(k) } else { k.all(name, out) }
        }
    }
}

fn entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let end = rest.find(';').filter(|e| *e <= 10);
        let c = end.and_then(|e| match &rest[1..e] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            n => {
                let n = n.strip_prefix('#')?;
                let n = n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok());
                char::from_u32(n?)
            }
        });
        out.push(c.unwrap_or('&'));
        rest = &rest[if c.is_some() { end.unwrap() + 1 } else { 1 }..];
    }
    out + rest
}

/// Lecture tolérante : un « & » seul ou une balise mal fermée ne font pas perdre les autres chansons.
fn xml(s: &str) -> Node {
    let mut open = vec![Node::default()];
    let mut rest = s;
    let close = |open: &mut Vec<Node>| {
        if open.len() > 1 {
            let n = open.pop().unwrap();
            open.last_mut().unwrap().kids.push(n);
        }
    };
    while let Some(p) = rest.find('<') {
        open.last_mut().unwrap().text.push_str(&entities(&rest[..p]));
        rest = &rest[p..];
        let skip = |end: &str| rest.find(end).map_or("", |e| &rest[e + end.len()..]);
        if rest.starts_with("<!--") {
            rest = skip("-->");
        } else if let Some(t) = rest.strip_prefix("<![CDATA[") {
            open.last_mut().unwrap().text.push_str(&t[..t.find("]]>").unwrap_or(t.len())]);
            rest = skip("]]>");
        } else if rest.starts_with("<?") || rest.starts_with("<!") {
            rest = skip(">");
        } else if let Some(t) = rest.strip_prefix("</") {
            let end = t.find('>').unwrap_or(t.len());
            let name = t[..end].trim().to_lowercase();
            if let Some(at) = open.iter().skip(1).rposition(|n| n.name == name) {
                while open.len() > at + 1 {
                    close(&mut open);
                }
            }
            rest = t.get(end + 1..).unwrap_or("");
        } else {
            // Fin de la balise, hors des valeurs entre guillemets.
            let mut q = None;
            let end = rest.char_indices().find(|(_, c)| {
                match q {
                    Some(x) if x == *c => q = None,
                    Some(_) => {}
                    None if matches!(c, '"' | '\'') => q = Some(*c),
                    None => return *c == '>',
                }
                false
            });
            let end = end.map_or(rest.len(), |(i, _)| i);
            let tag = &rest[1..end.max(1)];
            let alone = tag.ends_with('/');
            let tag = tag.trim_end_matches('/');
            let cut = tag.find(char::is_whitespace).unwrap_or(tag.len());
            let mut n = Node { name: tag[..cut].to_lowercase(), ..Default::default() };
            let mut a = &tag[cut..];
            while let Some(eq) = a.find('=') {
                let key = a[..eq].trim().to_lowercase();
                let v = a[eq + 1..].trim_start();
                let Some(q) = v.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
                let Some(e) = v[1..].find(q) else { break };
                n.attrs.insert(key, entities(&v[1..=e]));
                a = &v[e + 2..];
            }
            open.push(n);
            if alone {
                close(&mut open);
            }
            rest = rest.get(end + 1..).unwrap_or("");
        }
    }
    while open.len() > 1 {
        close(&mut open);
    }
    open.pop().unwrap()
}

// ---------------------------------------------------------------- logiciels

/// « &sta=0,45&xta=233 » : un seul texte pour tous les points. Le premier d'un même nom l'emporte, comme dans RadioDJ.
fn pairs(s: &str) -> HashMap<&str, f64> {
    let mut out = HashMap::new();
    for (k, v) in s.split('&').filter_map(|p| p.split_once('=')) {
        if let Some(v) = num(v) {
            out.entry(k.trim()).or_insert(v);
        }
    }
    out
}

fn names(t: Option<&Table>, id: &str) -> HashMap<String, String> {
    t.map(|t| t.iter().map(|r| (r.text(id), r.text("name"))).collect()).unwrap_or_default()
}

fn radiodj(t: &Tables) -> Vec<Track> {
    let subs = names(t.get("subcategory"), "id");
    let genres = names(t.get("genre"), "id");
    let name = |m: &HashMap<String, String>, k: &str| m.get(k).filter(|n| !n.eq_ignore_ascii_case("not set")).cloned().unwrap_or_default();
    t["songs"]
        .iter()
        .map(|r| {
            let c = pairs(r.get("cue_times"));
            let g = |k: &str| c.get(k).copied();
            let len = num(r.get("original_duration")).filter(|d| *d > 0.0).or(num(r.get("duration"))).unwrap_or(0.0);
            Track {
                kind: match r.get("song_type") {
                    "" | "0" => Kind::Song,
                    "1" | "2" => Kind::Jingle,
                    "4" => Kind::Ad,
                    _ => Kind::Other,
                },
                song: Song {
                    artist: r.text("artist"),
                    title: r.text("title"),
                    album: r.text("album"),
                    path: r.text("path"),
                    genre: name(&genres, r.get("id_genre")),
                    language: language(r.get("lang")),
                    year: year(r.get("year")),
                    rating: stars(num(r.get("rating")).unwrap_or(0.0), 5.0),
                    weight: weight(r.get("weight")),
                    bpm: num(r.get("bpm")).unwrap_or(0.0) as f32,
                    duration: len,
                    active_from: day(r.get("start_date")),
                    expiration: day(r.get("end_date")),
                    plays: num(r.get("count_played")).unwrap_or(0.0) as u32,
                    last_play: when(r.get("date_played")),
                    added: when(r.get("date_added")),
                    comment: r.text("comments"),
                    enabled: r.get("enabled") != "0",
                    ..blank()
                },
                cue: Cue {
                    start: g("sta"),
                    intro: g("int"),
                    hook_in: g("hin"),
                    hook_out: g("hou"),
                    outro: g("out"),
                    next: g("xta"),
                    end: g("end"),
                    fade_in: g("fin"),
                    fade_out: g("fou"),
                },
                groups: vec![name(&subs, r.get("id_subcat"))],
            }
        })
        .collect()
}

fn sam(t: &Tables) -> Vec<Track> {
    let cats = names(t.get("category"), "id");
    let mut of: HashMap<&str, Vec<String>> = HashMap::new();
    for r in t.get("categorylist").iter().flat_map(|t| t.iter()) {
        if let Some(c) = cats.get(r.get("categoryid")) {
            of.entry(r.get("songid")).or_default().push(c.clone());
        }
    }
    let list = &t["songlist"];
    // L'échelle dépend de la version : sur 5, ou sur 10 dès qu'une note dépasse 5.
    let max = if list.iter().any(|r| num(r.get("rating")).unwrap_or(0.0) > 5.0) { 10.0 } else { 5.0 };
    list.iter()
        .map(|r| {
            let c = pairs(r.get("xfade"));
            let duration = num(r.get("duration")).unwrap_or(0.0) / 1000.0;
            let on = |k: &str| c.get(k).is_none_or(|v| *v != 0.0);
            let ms = |k: &str| c.get(k).map(|v| v / 1000.0);
            // Un point négatif se compte depuis la fin.
            let at = |k: &str| ms(k).map(|v| if v < 0.0 && duration > 0.0 { duration + v } else { v }).filter(|v| *v > 0.0);
            let fade_out = ms("fot").filter(|_| on("foe")).or(ms("fo"));
            let next = at("x").filter(|_| on("xf"));
            let bpm = num(r.get("bpm")).filter(|b| *b > 0.0).or(c.get("bmp").or(c.get("bpm")).copied()).unwrap_or(0.0);
            Track {
                kind: match r.get("songtype").to_uppercase().as_str() {
                    "" | "S" => Kind::Song,
                    "J" | "I" | "P" | "X" => Kind::Jingle,
                    "A" => Kind::Ad,
                    _ => Kind::Other,
                },
                song: Song {
                    artist: r.text("artist"),
                    title: r.text("title"),
                    album: r.text("album"),
                    path: r.text("filename"),
                    genre: r.text("genre"),
                    year: year(r.get("albumyear")),
                    rating: stars(num(r.get("rating")).unwrap_or(0.0), max),
                    weight: weight(r.get("weight")),
                    bpm: bpm as f32,
                    duration,
                    plays: num(r.get("count_played")).unwrap_or(0.0) as u32,
                    last_play: when(r.get("date_played")),
                    added: when(r.get("date_added")),
                    comment: if r.get("info").is_empty() { r.text("comments") } else { r.text("info") },
                    ..blank()
                },
                cue: Cue {
                    start: at("c"),
                    intro: at("i"),
                    outro: at("o"),
                    // Le fondu de SAM part du point d'enchaînement.
                    end: at("e").filter(|_| next.is_none() || fade_out.is_none()),
                    next,
                    fade_in: ms("fit").filter(|_| on("fie")).or(ms("fi")),
                    fade_out,
                    ..Default::default()
                },
                groups: of.remove(r.get("id")).unwrap_or_default(),
            }
        })
        .collect()
}

/// Heures permises de Rivendell : « 06:00:00 » à « 09:59:59 », ou à cheval sur minuit.
fn dayparts(from: &str, to: &str) -> Vec<bool> {
    let (Some(a), Some(b)) = (secs(from), secs(to)) else { return vec![true; 24] };
    if a == b {
        return vec![true; 24];
    }
    let inside = |t: f64| if a < b { t >= a && t < b } else { t >= a || t < b };
    (0..24).map(|h| (0..60).any(|m| inside((h * 3600 + m * 60) as f64))).collect()
}

fn rivendell(t: &Tables) -> Vec<Track> {
    let mut cuts: HashMap<&str, Vec<Row>> = HashMap::new();
    for r in t["cuts"].iter() {
        cuts.entry(r.get("cart_number")).or_default().push(r);
    }
    let mut out = vec![];
    // Type 2 : une macro, sans fichier audio.
    for r in t["cart"].iter().filter(|r| r.get("type") != "2") {
        let Some(mut list) = cuts.remove(r.get("number")) else { continue };
        list.sort_by_key(|c| c.get("cut_name"));
        let genre = r.get("sched_codes").split_whitespace().next().unwrap_or("").trim_matches('.').to_string();
        let groups = vec![r.text("group_name")];
        let kind = guess(&genre, &groups, "");
        let good = |c: &Row| c.get("validity") != "0";
        if kind == Kind::Song {
            // Plusieurs prises d'une même chanson : la première qui peut passer.
            let best = list.iter().position(good).unwrap_or(0);
            list = vec![list[best]];
        }
        let many = list.len() > 1;
        for c in list {
            let ms = |k: &str| num(c.get(k)).filter(|v| *v >= 0.0).map(|v| v / 1000.0);
            let (start, stop) = (ms("start_point"), ms("end_point"));
            let (segue, down) = (ms("segue_start_point"), ms("fadedown_point"));
            let title = match c.get("description") {
                d if many && !d.is_empty() => format!("{} - {d}", r.get("title")),
                _ => r.text("title"),
            };
            out.push(Track {
                kind,
                song: Song {
                    artist: r.text("artist"),
                    title,
                    album: r.text("album"),
                    path: format!("/var/snd/{}.wav", c.get("cut_name")),
                    genre: genre.clone(),
                    year: year(r.get("year")),
                    bpm: num(r.get("bpm")).unwrap_or(0.0) as f32,
                    // LENGTH ne compte que la partie entre les points Début et Fin.
                    duration: (ms("length").unwrap_or(0.0) + start.unwrap_or(0.0)).max(stop.unwrap_or(0.0)),
                    hours: dayparts(c.get("start_daypart"), c.get("end_daypart")),
                    days: ["mon", "tue", "wed", "thu", "fri", "sat", "sun"].iter().map(|d| c.get(d) != "N").collect(),
                    active_from: day(c.get("start_datetime")),
                    expiration: day(c.get("end_datetime")),
                    plays: num(c.get("play_counter")).unwrap_or(0.0) as u32,
                    last_play: when(c.get("last_play_datetime")),
                    added: when(c.get("origin_datetime")),
                    comment: r.text("notes"),
                    enabled: good(&c),
                    ..blank()
                },
                cue: Cue {
                    start,
                    // Zone de parole au début de la chanson : sa fin est celle de l'intro.
                    intro: ms("talk_end_point"),
                    hook_in: ms("hook_start_point"),
                    hook_out: ms("hook_end_point"),
                    next: segue,
                    end: if segue.is_some() { ms("segue_end_point").or(stop) } else { stop },
                    fade_in: ms("fadeup_point").map(|v| v - start.unwrap_or(0.0)),
                    fade_out: down.zip(stop).map(|(d, s)| s - d),
                    ..Default::default()
                },
                groups: groups.clone(),
            });
        }
    }
    out
}

/// Une fiche d'AzuraCast, d'où qu'elle vienne : `get` rend une case par son nom, `cue` un des points de mix.
fn azura(get: impl Fn(&str) -> String, cue: impl Fn(&str) -> Option<f64>, groups: Vec<String>) -> Track {
    let (mut artist, mut title) = (get("artist"), get("title"));
    if artist.is_empty() && title.is_empty() {
        (artist, title) = split_name(&get("text"));
    }
    let end = cue("cue_out");
    let custom = |k: &str| Some(get(k)).filter(|v| !v.is_empty()).unwrap_or_else(|| get(&format!("custom_field_{k}")));
    let (genre, path) = (get("genre"), get("path"));
    Track {
        kind: guess(&genre, &groups, &path),
        song: Song {
            artist,
            title,
            album: get("album"),
            path,
            genre,
            year: year(&custom("year")),
            language: language(&custom("language")),
            bpm: num(&custom("bpm")).unwrap_or(0.0) as f32,
            duration: secs(&get("length")).unwrap_or(0.0),
            added: get("uploaded_at").parse().unwrap_or(0),
            ..blank()
        },
        cue: Cue {
            start: cue("cue_in"),
            // `fade_overlap` : anciennes versions.
            next: cue("cross_start_next").or(end.zip(cue("fade_overlap")).map(|(e, o)| e - o)),
            end,
            fade_in: cue("fade_in"),
            fade_out: cue("fade_out"),
            ..Default::default()
        },
        groups,
    }
}

fn json_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// Le réglage de la personne passe avant le calcul d'AzuraCast.
fn azura_cue(extra: &Value, auto: &Value, own: impl Fn(&str) -> String, k: &str) -> Option<f64> {
    let of = |v: &Value| secs(&json_text(v.get(k).or_else(|| v.get(format!("liq_{k}")))?));
    of(extra).or_else(|| of(auto)).or_else(|| secs(&own(k)))
}

fn azura_tables(t: &Tables) -> Vec<Track> {
    let lists = names(t.get("station_playlists"), "id");
    let mut of: HashMap<&str, Vec<String>> = HashMap::new();
    for r in t.get("station_playlist_media").iter().flat_map(|t| t.iter()) {
        if let Some(n) = lists.get(r.get("playlist_id")) {
            of.entry(r.get("media_id")).or_default().push(n.clone());
        }
    }
    let read = |s: &str| serde_json::from_str::<Value>(s).unwrap_or(Value::Null);
    t["station_media"]
        .iter()
        .map(|r| {
            let (extra, auto) = (read(r.get("extra_metadata")), read(r.get("computed_auto_cue")));
            azura(|k| r.text(k), |k| azura_cue(&extra, &auto, |k| r.text(k), k), of.remove(r.get("id")).unwrap_or_default())
        })
        .collect()
}

fn azura_json(v: &Value, out: &mut Vec<Track>) {
    match v {
        Value::Array(l) => l.iter().for_each(|v| azura_json(v, out)),
        Value::Object(o) => {
            // La liste des fichiers range la fiche dans « media », et le chemin à côté.
            let m = o.get("media").filter(|m| m.is_object()).unwrap_or(v);
            if !["path", "title", "artist"].iter().all(|k| m.get(k).or(o.get(*k)).is_some()) {
                return o.values().for_each(|v| azura_json(v, out));
            }
            let get = |k: &str| {
                let field = m.get("custom_fields").and_then(|c| c.get(k));
                m.get(k).or(o.get(k)).or(field).map(json_text).unwrap_or_default()
            };
            let lists = m.get("playlists").and_then(|l| l.as_array()).into_iter().flatten();
            let groups = lists.map(|p| p.get("name").map_or_else(|| json_text(p), json_text)).filter(|n| !n.is_empty()).collect();
            let of = |k: &str| m.get(k).unwrap_or(&Value::Null);
            out.push(azura(get, |k| azura_cue(of("extra_metadata"), of("computed_auto_cue"), get, k), groups));
        }
        _ => {}
    }
}

fn azura_csv(b: &[u8]) -> Option<Vec<Track>> {
    let (head, rows) = parse_csv_rows(b);
    let mut t = Table::default();
    head.iter().for_each(|h| {
        t.col(h.trim().trim_start_matches('\u{feff}'));
    });
    if !(t.has("unique_id") && t.has("path") && t.has("title")) {
        return None;
    }
    t.rows = rows.into_iter().map(|r| r.into_iter().map(Some).collect()).collect();
    let track = |r: Row| {
        let groups = r.get("playlists").split(';').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        azura(|k| r.text(k), |k| secs(r.get(k)), groups)
    };
    Some(t.iter().map(track).collect())
}

fn radioboss(t: &Tables) -> Vec<Track> {
    let tags: HashMap<&str, Row> = t.get("taginfo").iter().flat_map(|t| t.iter()).map(|r| (r.get("track_id"), r)).collect();
    t["tracks2"]
        .iter()
        .map(|r| {
            let tag = |k: &str| tags.get(r.get("track_id")).map(|t| t.text(k)).unwrap_or_default();
            let genre = tag("genre");
            Track {
                kind: guess(&genre, &[], r.get("fn")),
                song: Song {
                    artist: tag("artist"),
                    title: tag("title"),
                    album: tag("album"),
                    path: r.text("fn"),
                    genre,
                    year: year(&tag("year")),
                    rating: stars(num(&tag("rating")).unwrap_or(0.0), 10.0),
                    bpm: num(&tag("bpm")).unwrap_or(0.0) as f32,
                    plays: num(r.get("playcount")).unwrap_or(0.0) as u32,
                    last_play: when(r.get("lastplayed")),
                    comment: tag("comment"),
                    enabled: matches!(r.get("disablesong"), "" | "0"),
                    ..blank()
                },
                // Tracks.db ne donne pas l'unité de ses points de mix : RT One calcule les siens.
                cue: Cue::default(),
                groups: vec![],
            }
        })
        .collect()
}

fn radioboss_xml(l: &[&Node]) -> Vec<Track> {
    let track = |n: &&Node| {
        let point = |k: &str| secs(n.attr(k)).filter(|v| *v > 0.0);
        Track {
            kind: guess(n.attr("genre"), &[], n.attr("filename")),
            song: Song {
                artist: n.attr("artist").into(),
                title: n.attr("title").into(),
                album: n.attr("album").into(),
                path: n.attr("filename").into(),
                genre: n.attr("genre").into(),
                year: year(n.attr("year")),
                rating: stars(num(n.attr("rating")).unwrap_or(0.0), 10.0),
                bpm: num(n.attr("bpm")).unwrap_or(0.0) as f32,
                duration: secs(n.attr("duration")).unwrap_or(0.0),
                plays: num(n.attr("playcount")).unwrap_or(0.0) as u32,
                last_play: when(n.attr("lastplayed")),
                comment: n.attr("comment").into(),
                ..blank()
            },
            cue: Cue { intro: point("intro"), outro: point("outro"), next: point("mix"), fade_in: point("fadein"), fade_out: point("fadeout"), ..Default::default() },
            groups: vec![],
        }
    };
    l.iter().map(track).collect()
}

/// Une fiche de mAirList. Les versions récentes écrivent des secondes (« 165.068 »), les anciennes des dix-millionièmes
/// de seconde (« 1370906066 ») : le format ne le dit pas, la grandeur des nombres si.
fn mairlist(mut song: Song, kind: &str, length: &str, marks: &[(String, String)], attrs: &[(String, String)], groups: Vec<String>) -> Track {
    let all = || marks.iter().map(|(_, v)| v.as_str()).chain([length]);
    let ticks = !all().any(|v| v.contains(['.', ','])) && all().filter_map(num).any(|v| v.abs() >= 1e6);
    let time = |s: &str| secs(s).map(|v| if ticks { v / 1e7 } else { v });
    let at = |k: &str| marks.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).and_then(|(_, v)| time(v));
    let tag = |k: &str| attrs.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.trim().to_string()).unwrap_or_default();
    song.album = tag("album");
    song.genre = tag("genre");
    song.year = year(&if tag("year").is_empty() { tag("date") } else { tag("year") });
    song.language = language(&tag("language"));
    song.bpm = num(&tag("bpm")).unwrap_or(0.0) as f32;
    song.duration = time(length).unwrap_or(0.0);
    let (start, fade) = (at("cuein"), at("fadeout"));
    Track {
        kind: match kind.to_lowercase().as_str() {
            "" => guess(&song.genre, &groups, &song.path),
            "music" | "cover" | "instrumental" => Kind::Song,
            "jingle" | "sweeper" | "drop" | "station id" | "promo" => Kind::Jingle,
            "advertising" => Kind::Ad,
            _ => Kind::Other,
        },
        cue: Cue {
            start,
            // Le chant commence au dernier des repères d'intro.
            intro: at("ramp3").or(at("ramp2")).or(at("ramp1")),
            hook_in: at("hookin"),
            hook_out: at("hookout"),
            outro: at("outro"),
            next: at("startnext").or(fade),
            end: at("cueout"),
            fade_in: at("fadein").map(|v| v - start.unwrap_or(0.0)),
            fade_out: None,
        },
        song,
        groups,
    }
}

fn mairlist_xml(l: &[&Node], file: &Path) -> Vec<Track> {
    let mut out = vec![];
    for n in l.iter().filter(|n| matches!(n.attr("class").to_lowercase().as_str(), "file" | "")) {
        let mut path = n.text("filename").to_string();
        if path.is_empty() {
            // « Titre.mp3.mmd », à côté de « Titre.mp3 ».
            let own = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("mmd")) && l.len() == 1;
            if !own {
                continue;
            }
            path = file.with_extension("").to_string_lossy().into_owned();
        }
        let song = Song { artist: n.text("artist").into(), title: n.text("title").into(), path, comment: n.text("comment").into(), ..blank() };
        let kids = |k: &str| n.kid(k).map_or(&[][..], |k| &k.kids[..]);
        let marks: Vec<_> = kids("markers").iter().chain(kids("cuedata")).map(|m| (m.attr("type").to_string(), m.attr("position").to_string())).collect();
        let attrs: Vec<_> = kids("attributes").iter().map(|a| (a.text("name").to_string(), a.text("value").to_string())).collect();
        out.push(mairlist(song, n.text("type"), n.text("duration"), &marks, &attrs, vec![]));
    }
    out
}

fn mairlist_tables(t: &Tables) -> Vec<Track> {
    let folders = names(t.get("folders"), "idx");
    let mut of: HashMap<&str, Vec<String>> = HashMap::new();
    for r in t.get("item_folders").iter().flat_map(|t| t.iter()) {
        if let Some(n) = folders.get(r.get("folder")) {
            of.entry(r.get("item")).or_default().push(n.clone());
        }
    }
    let list = |table: &str, key: &str, val: &str| {
        let mut m: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for r in t.get(table).iter().flat_map(|t| t.iter()) {
            m.entry(r.text("item")).or_default().push((r.text(key), r.text(val)));
        }
        m
    };
    let (mut attrs, mut marks) = (list("item_attributes", "name", "value"), list("item_markers", "type", "position"));
    let files = t["items"].iter().filter(|r| !r.get("filename").is_empty());
    files
        .map(|r| {
            let id = r.get("idx");
            let mut m = marks.remove(id).unwrap_or_default();
            if m.is_empty() && r.get("xmldata").contains('<') {
                // Selon les versions, les points sont écrits en XML dans la fiche.
                let x = xml(r.get("xmldata"));
                let mut found = vec![];
                x.all("marker", &mut found);
                x.all("cuedataitem", &mut found);
                m = found.iter().map(|m| (m.attr("type").to_string(), m.attr("position").to_string())).collect();
            }
            let song = Song { artist: r.text("artist"), title: r.text("title"), path: r.text("filename"), comment: r.text("comment"), ..blank() };
            let kind = if r.t.has("itemtype") { r.get("itemtype") } else { r.get("type") };
            mairlist(song, kind, r.get("duration"), &m, &attrs.remove(id).unwrap_or_default(), of.remove(id).unwrap_or_default())
        })
        .collect()
}

// ---------------------------------------------------------------- mise en forme

fn split_name(s: &str) -> (String, String) {
    s.split_once(" - ").map_or((String::new(), s.trim().to_string()), |(a, t)| (a.trim().to_string(), t.trim().to_string()))
}

/// Points de RT One, et durée du fondu de sortie.
fn marks(c: &Cue, duration: &mut f64, default_fade: f64) -> (Marks, f64) {
    let pos = |v: Option<f64>| v.filter(|v| v.is_finite() && *v > 0.0);
    let (next, fade) = match (pos(c.next), pos(c.end), pos(c.fade_out)) {
        // Le fondu de RT One part de Next : il dure jusqu'à la fin prévue du son.
        (Some(n), Some(e), _) if e > n + 0.05 => (n, e - n),
        (Some(n), _, f) => (n, f.unwrap_or(default_fade)),
        (None, Some(e), f) => ((e - f.unwrap_or(0.0)).max(0.0), f.unwrap_or(0.0)),
        (None, None, f) => (0.0, f.unwrap_or(default_fade)),
    };
    let at = |v| pos(v).map_or(0.0, |v| (v * 1000.0).round() / 1000.0);
    let mut m = Marks {
        start: at(c.start),
        intro: at(c.intro),
        refrain_in: at(c.hook_in),
        refrain_out: at(c.hook_out),
        outro: at(c.outro),
        end: at(Some(next)),
        fade_in: at(c.fade_in).min(15.0),
    };
    if *duration > 0.0 && m.end > *duration {
        // Une durée écrite « 03:04 » a perdu ses décimales.
        if m.end - *duration < 1.0 { *duration = m.end } else { m.end = *duration }
    }
    if m.end <= 0.0 && (m.start > 0.0 || m.sung()) {
        m.end = *duration;
    }
    // Des points dans le désordre ne veulent rien dire.
    if m.end > 0.0 && m.start >= m.end {
        m.start = 0.0;
    }
    let inside = |v: f64| v > m.start && (m.end <= 0.0 || v < m.end);
    let (intro, outro, hook) = (inside(m.intro), inside(m.outro), inside(m.refrain_in) && m.refrain_out > m.refrain_in);
    if !intro {
        m.intro = 0.0;
    }
    if !outro {
        m.outro = 0.0;
    }
    if !hook {
        (m.refrain_in, m.refrain_out) = (0.0, 0.0);
    }
    if m.end <= 0.0 {
        m = Marks::default();
    }
    (m, ((fade * 1000.0).round() / 1000.0).clamp(0.0, 15.0))
}

fn sort_out(soft: Soft, tracks: Vec<Track>, default_fade: f64) -> Found {
    let mut out = Found { soft, songs: vec![], jingles: vec![], ads: 0, others: 0, present: 0 };
    let mut seen = HashSet::new();
    for Track { kind, mut song, cue, groups } in tracks {
        if song.path.is_empty() && song.title.is_empty() {
            continue;
        }
        // Un même fichier, deux fois dans une playlist.
        if !song.path.is_empty() && !seen.insert(song.path.replace('/', "\\").to_lowercase()) {
            continue;
        }
        match kind {
            Kind::Ad => out.ads += 1,
            Kind::Other => out.others += 1,
            _ => {
                if song.title.is_empty() {
                    let (a, t) = split_name(&crate::files::stem(&song.path));
                    if song.artist.is_empty() {
                        song.artist = a;
                    }
                    song.title = t;
                }
                (song.marks, song.fade_out) = marks(&cue, &mut song.duration, default_fade);
                let mut groups = groups.into_iter().filter(|g| !g.is_empty() && !g.eq_ignore_ascii_case(&song.genre)).collect::<Vec<_>>().into_iter();
                if kind == Kind::Song {
                    song.style = groups.next().unwrap_or_default();
                    song.genre3 = groups.next().unwrap_or_default();
                    out.songs.push(song);
                } else {
                    let s = song;
                    out.jingles.push(Jingle {
                        title: s.title,
                        family: groups.next().unwrap_or_default(),
                        path: s.path,
                        duration: s.duration,
                        marks: s.marks,
                        fade_out: s.fade_out,
                        enabled: s.enabled,
                        comment: s.comment,
                        hours: s.hours,
                        days: s.days,
                        ..Default::default()
                    });
                }
            }
        }
    }
    let paths = out.songs.iter().map(|s| &s.path).chain(out.jingles.iter().map(|j| &j.path));
    // Un dossier absent n'est demandé qu'une fois : un disque réseau éteint met longtemps à répondre.
    let mut dirs: HashMap<PathBuf, bool> = HashMap::new();
    out.present = paths.filter(|p| there(p, &mut dirs)).count();
    out
}

fn there(path: &str, dirs: &mut HashMap<PathBuf, bool>) -> bool {
    let p = Path::new(path);
    let Some(dir) = p.parent().filter(|_| p.has_root()) else { return false };
    *dirs.entry(dir.to_path_buf()).or_insert_with(|| dir.is_dir()) && p.is_file()
}

/// Lit un ou plusieurs fichiers (les `.mmd` de mAirList vont un par chanson). À appeler hors du fil de l'interface.
pub fn read(files: &[PathBuf], default_fade: f64) -> Result<Found, String> {
    let mut soft = None;
    let mut tracks = vec![];
    for f in files {
        let one = read_one(f).map_err(|e| if files.len() > 1 { format!("{} : {e}", f.display()) } else { e })?;
        if *soft.get_or_insert(one.0) != one.0 {
            return Err(t!("ces fichiers viennent de logiciels différents").into());
        }
        tracks.extend(one.1);
    }
    let found = sort_out(soft.ok_or(t!("aucun fichier"))?, tracks, default_fade);
    if found.songs.is_empty() && found.jingles.is_empty() {
        return Err(t!("aucune chanson dans ce fichier").into());
    }
    Ok(found)
}

fn read_one(path: &Path) -> Result<(Soft, Vec<Track>), String> {
    use std::io::Read;
    let mut head = vec![];
    std::fs::File::open(path).and_then(|f| f.take(16).read_to_end(&mut head)).map_err(|e| e.to_string())?;
    if head.starts_with(b"SQLite format 3") {
        return tables(&sqlite(path)?);
    }
    let mut b = std::fs::read(path).map_err(|e| e.to_string())?;
    // Export redirigé par PowerShell : UTF-16.
    if b.starts_with(&[0xff, 0xfe]) || b.starts_with(&[0xfe, 0xff]) {
        b = encoding_rs::UTF_16LE.decode(&b).0.into_owned().into_bytes();
    }
    let b = b.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&b);
    match b.trim_ascii_start().first() {
        Some(b'<') => {
            let x = xml(&decode_bytes(b));
            let mut items = vec![];
            x.all("playlistitem", &mut items);
            if !items.is_empty() {
                return Ok((Soft::MAirList, mairlist_xml(&items, path)));
            }
            x.all("track", &mut items);
            items.retain(|n| !n.attr("filename").is_empty());
            if !items.is_empty() {
                return Ok((Soft::RadioBoss, radioboss_xml(&items)));
            }
        }
        Some(b'[' | b'{') => {
            let mut out = vec![];
            azura_json(&serde_json::from_slice(b).map_err(|e| e.to_string())?, &mut out);
            if !out.is_empty() {
                return Ok((Soft::AzuraCast, out));
            }
        }
        _ => {
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
                if let Some(l) = azura_csv(b) {
                    return Ok((Soft::AzuraCast, l));
                }
            }
            return tables(&sql(b));
        }
    }
    Err(t!("contenu non reconnu").into())
}

fn tables(t: &Tables) -> Result<(Soft, Vec<Track>), String> {
    let has = |n: &str, c: &str| t.get(n).is_some_and(|t| t.has(c) && !t.rows.is_empty());
    Ok(if has("songs", "path") && has("songs", "cue_times") {
        (Soft::RadioDj, radiodj(t))
    } else if has("songlist", "filename") {
        (Soft::Sam, sam(t))
    } else if has("cart", "number") && has("cuts", "cut_name") {
        (Soft::Rivendell, rivendell(t))
    } else if has("station_media", "path") {
        (Soft::AzuraCast, azura_tables(t))
    } else if has("tracks2", "fn") {
        (Soft::RadioBoss, radioboss(t))
    } else if has("items", "filename") && has("items", "idx") {
        (Soft::MAirList, mairlist_tables(t))
    } else {
        return Err(t!("aucune table de chansons reconnue dans ce fichier").into());
    })
}

/// Cherche dans `base` les fichiers qui ne sont pas à l'endroit indiqué, par leur nom puis par la fin de leur dossier.
/// Rend les chemins corrigés, `None` pour ceux qui ne changent pas. À appeler hors du fil de l'interface.
pub fn relocate(paths: &[String], base: &Path) -> Vec<Option<String>> {
    fn walk(dir: &Path, depth: usize, out: &mut HashMap<String, Vec<String>>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() && depth > 0 => walk(&p, depth - 1, out),
                Ok(t) if !t.is_dir() => {
                    let s = p.to_string_lossy().into_owned();
                    out.entry(crate::files::key(&s)).or_default().push(s);
                }
                _ => {}
            }
        }
    }
    let mut known = HashMap::new();
    walk(base, 12, &mut known);
    let parts = |p: &str| p.split(['/', '\\']).filter(|x| !x.is_empty()).map(|x| x.to_lowercase()).collect::<Vec<_>>();
    let mut dirs = HashMap::new();
    paths
        .iter()
        .map(|p| {
            if p.is_empty() || there(p, &mut dirs) {
                return None;
            }
            let want = parts(p);
            let near = |c: &String| parts(c).iter().rev().zip(want.iter().rev()).take_while(|(a, b)| a == b).count();
            let hit = known.get(&crate::files::key(p)).and_then(|l| l.iter().max_by_key(|c| near(c)).cloned());
            // Un chemin sans disque ni dossier de départ ne mène nulle part : au moins, il part du bon dossier.
            let whole = Path::new(p).has_root() || p.contains(":\\");
            hit.or_else(|| (!whole).then(|| base.join(p).to_string_lossy().into_owned()))
        })
        .collect()
}

#[cfg(test)]
#[path = "other_db_tests.rs"]
mod tests;
