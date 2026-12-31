//! Agenda / News à distance : RT Link lit la liste (`GET /api/news`) et la change (`POST /api/news`), une demande à la
//! fois. Tout se fait dans le fil principal, sur les données que RT One est en train de montrer.

use crate::app::App;
use crate::model::*;
use crate::news::{Bulletin, Story};
use crate::remote::{vet, MeReply, RemoteState};
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};
use std::sync::mpsc::Sender;
use std::sync::Mutex;

/// Ce que RT Link demande. `rev` : la version qu'il a lue, pour ne pas écraser un changement fait entre-temps.
#[derive(Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum NewsOp {
    /// La liste, sauf s'il a déjà cette version.
    List { rev: u64 },
    Create { name: String },
    Rename { id: u64, name: String },
    /// `seen` : versions des infos puis de l'habillage qu'il montrait.
    Delete { id: u64, #[serde(default)] seen: Vec<u64> },
    Copy { id: u64 },
    /// Une info changée, ou une nouvelle : son numéro est alors 0.
    Story { news: u64, #[serde(default)] rev: u64, story: Story },
    Points { news: u64, story: u64, path: String, marks: Marks, fade_out: f64 },
    DropStory { news: u64, story: u64, #[serde(default)] rev: u64 },
    /// `before` : l'info qui la suivra, là où RT Link la montre. `to` seul : une version d'avant.
    MoveStory { news: u64, story: u64, to: usize, #[serde(default)] before: Option<u64> },
    CopyStory { news: u64, story: u64, to: u64 },
    /// Intro, entre deux infos, outro.
    Pack { news: u64, rev: u64, before: Vec<PlaylistItem>, between: Vec<PlaylistItem>, after: Vec<PlaylistItem> },
    /// En tête de la playlist à l'antenne.
    Now { id: u64 },
}

type Refusal = (u16, String);

pub struct NewsAsk {
    pub op: NewsOp,
    pub me: MeReply,
    pub done: Sender<Result<Value, Refusal>>,
}

fn no<T>(code: u16, why: &str) -> Result<T, Refusal> {
    Err((code, why.into()))
}

fn rev<T: Serialize>(v: &T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(v).unwrap_or_default().hash(&mut h);
    h.finish()
}

/// Ce qu'on règle dans la fiche d'une info. Ses points, calculés tout seuls ou réglés à part, n'en font pas partie.
fn story_rev(s: &Story) -> u64 {
    rev(&(&s.title, &s.path, s.enabled, &s.from_date, s.from_time, &s.to_date, s.to_time, &s.days, s.shuffle))
}

fn clean(name: &str) -> String {
    name.trim().chars().take(200).collect()
}

fn listing(db: &Database, had: u64) -> Value {
    let mut paths: Vec<&String> = db.bulletins.iter().flat_map(|b| &b.stories).map(|s| &s.path).filter(|p| !p.is_empty()).collect();
    paths.sort();
    paths.dedup();
    let news: Vec<Value> = db
        .bulletins
        .iter()
        .map(|b| {
            let stories: Vec<Value> = b.stories.iter().map(|s| json!({ "rev": story_rev(s), "story": s })).collect();
            json!({ "id": b.id, "name": b.name, "stories": stories, "pack_rev": rev(&b.pack), "before": b.pack.before, "between": b.pack.between, "after": b.pack.after })
        })
        .collect();
    let now = crate::ntp::now().naive_local().format("%Y-%m-%dT%H:%M:%S").to_string();
    let rev = rev(&news).max(1);
    json!({ "rev": rev, "now": now, "news": (rev != had).then_some(news) })
}

impl NewsOp {
    /// Ce que ce compte n'a pas le droit de faire ici.
    fn denied(&self, me: &MeReply) -> Option<&'static str> {
        let p = &me.news;
        match self {
            NewsOp::List { .. } => None,
            NewsOp::Create { .. } | NewsOp::Copy { .. } | NewsOp::CopyStory { .. } => (!p.add).then_some("ajout dans Agenda / News"),
            NewsOp::Story { story, .. } if story.id == 0 => (!p.add).then_some("ajout dans Agenda / News"),
            NewsOp::Delete { .. } | NewsOp::DropStory { .. } => (!p.delete).then_some("suppression dans Agenda / News"),
            NewsOp::Now { .. } => (!me.live).then_some("prise d'antenne en direct"),
            _ => (!p.edit).then_some("modification dans Agenda / News"),
        }
    }
    /// Lignes que cette demande ferait jouer.
    fn rows(&self) -> Vec<PlaylistItem> {
        match self {
            NewsOp::Story { story, .. } => vec![story.item("")],
            NewsOp::Pack { before, between, after, .. } => before.iter().chain(between).chain(after).cloned().collect(),
            _ => vec![],
        }
    }
}

impl Database {
    fn news_mut(&mut self, id: u64) -> Result<&mut Bulletin, Refusal> {
        self.bulletins.iter_mut().find(|b| b.id == id).ok_or((404, "Cet agenda ou ce flash info n'existe plus dans RT One".into()))
    }
    fn story_at(&mut self, news: u64, story: u64) -> Result<(&mut Bulletin, usize), Refusal> {
        let b = self.news_mut(news)?;
        match b.stories.iter().position(|s| s.id == story) {
            Some(i) => Ok((b, i)),
            None => no(404, "Cette info n'est plus dans RT One"),
        }
    }

    /// Fait ce qui est demandé. Rend la réponse, et ce qui a changé, à noter au journal.
    fn news_do(&mut self, op: NewsOp, now: NaiveDateTime, place: usize) -> Result<(Value, String), Refusal> {
        Ok(match op {
            NewsOp::List { rev } => (listing(self, rev), String::new()),
            NewsOp::Create { name } => {
                let name = clean(&name);
                if name.is_empty() {
                    return no(400, "Donnez-lui un nom");
                }
                let id = self.add_bulletin(&name);
                (json!({ "id": id }), format!("« {} » créé", self.news_mut(id)?.name))
            }
            NewsOp::Rename { id, name } => {
                let name = clean(&name);
                if name.is_empty() {
                    return no(400, "Donnez-lui un nom");
                }
                let old = std::mem::replace(&mut self.news_mut(id)?.name, name.clone());
                (json!({ "id": id }), format!("« {old} » renommé « {name} »"))
            }
            NewsOp::Delete { id, seen } => {
                let b = self.news_mut(id)?;
                let name = b.name.clone();
                if !seen.is_empty() && !b.stories.iter().map(story_rev).chain([rev(&b.pack)]).eq(seen) {
                    return no(409, "Cet agenda a été changé ailleurs entre-temps : regardez-le avant de le supprimer");
                }
                self.bulletins.retain(|b| b.id != id);
                (json!({}), format!("« {name} » supprimé"))
            }
            NewsOp::Copy { id } => {
                let name = self.news_mut(id)?.name.clone();
                let new = self.copy_bulletin(id);
                (json!({ "id": new }), format!("« {name} » dupliqué"))
            }
            NewsOp::Story { news, rev, mut story } => {
                (story.title, story.from_time, story.to_time) = (clean(&story.title), story.from_time.min(86_399), story.to_time.min(86_399));
                if story.days.len() != 7 {
                    story.days = vec![true; 7];
                }
                if story.over(now) {
                    return no(400, "La date de fin de cette info est déjà passée");
                }
                if story.id == 0 {
                    let id = self.new_id();
                    let b = self.news_mut(news)?;
                    let said = format!("« {} » ajoutée dans « {} »", story.title, b.name);
                    let rev = story_rev(&story);
                    b.stories.push(Story { id, ..story });
                    return Ok((json!({ "id": id, "rev": rev }), said));
                }
                let (b, i) = self.story_at(news, story.id)?;
                let s = &mut b.stories[i];
                if story_rev(s) != rev {
                    return no(409, "Cette info a été changée ailleurs entre-temps");
                }
                if s.path == story.path {
                    (story.duration, story.marks, story.fade_out, story.points) = (s.duration, s.marks.clone(), s.fade_out, s.points);
                } else if story.duration == s.duration && story.marks == s.marks {
                    // Un autre son, renvoyé avec les points de l'ancien : ils sont à refaire.
                    let path = std::mem::take(&mut story.path);
                    story.set_file(path);
                }
                let (id, rev, said) = (story.id, story_rev(&story), format!("« {} » modifiée dans « {} »", story.title, b.name));
                b.stories[i] = story;
                (json!({ "id": id, "rev": rev }), said)
            }
            NewsOp::Points { news, story, path, marks, fade_out } => {
                let (b, i) = self.story_at(news, story)?;
                let s = &mut b.stories[i];
                if s.path != path {
                    return no(409, "Le son de cette info a été changé entre-temps");
                }
                (s.marks, s.fade_out, s.points) = (marks, fade_out, crate::automix::Points::Done);
                (json!({ "id": story }), format!("points de « {} » réglés dans « {} »", s.title, b.name))
            }
            NewsOp::DropStory { news, story, rev } => {
                let (b, i) = self.story_at(news, story)?;
                if rev != 0 && story_rev(&b.stories[i]) != rev {
                    return no(409, "Cette info a été changée ailleurs entre-temps");
                }
                let s = b.stories.remove(i);
                (json!({}), format!("« {} » retirée de « {} »", s.title, b.name))
            }
            NewsOp::MoveStory { news, story, to, before } => {
                let (b, i) = self.story_at(news, story)?;
                let s = b.stories.remove(i);
                let said = format!("« {} » déplacée dans « {} »", s.title, b.name);
                let to = before.and_then(|id| b.stories.iter().position(|x| x.id == id)).unwrap_or(to);
                b.stories.insert(to.min(b.stories.len()), s);
                (json!({}), said)
            }
            NewsOp::CopyStory { news, story, to } => {
                let (b, i) = self.story_at(news, story)?;
                let mut s = b.stories[i].clone();
                s.id = self.new_id();
                let (id, b) = (s.id, self.news_mut(to)?);
                let said = format!("« {} » copiée dans « {} »", s.title, b.name);
                b.stories.push(s);
                (json!({ "id": id }), said)
            }
            NewsOp::Pack { news, rev: had, before, between, after } => {
                let mut l = [before, between, after];
                let lost = crate::command_run::drop_foreign_launches(self, l.iter_mut().flatten());
                let mut seen = std::collections::HashSet::new();
                for it in l.iter_mut().flatten() {
                    it.news = None;
                    if it.uid == 0 || !seen.insert(it.uid) {
                        it.uid = self.new_id();
                        seen.insert(it.uid);
                    }
                }
                let b = self.news_mut(news)?;
                if rev(&b.pack) != had {
                    return no(409, "L'habillage a été changé ailleurs entre-temps");
                }
                [b.pack.before, b.pack.between, b.pack.after] = l;
                (json!({ "launches": lost }), format!("intro, entre les infos ou outro de « {} » modifiés", b.name))
            }
            NewsOp::Now { id } => {
                let name = self.news_mut(id)?.name.clone();
                if !self.news_now(id, now, place) {
                    return no(409, "Aucune info à diffuser en ce moment");
                }
                (json!({}), format!("« {name} » inséré à l'antenne"))
            }
        })
    }

    /// Droits et sons vérifiés, puis fait.
    fn news_ask(&mut self, s: &mut RemoteState, op: NewsOp, me: &MeReply, now: NaiveDateTime, place: usize) -> Result<(Value, String), Refusal> {
        if let Some(what) = op.denied(me) {
            return Err((403, format!("Permission refusée : {what}")));
        }
        s.news.clone_from(&self.bulletins);
        if matches!(op, NewsOp::Now { .. }) && s.status.block {
            return no(409, "La playlist est verrouillée (« Bloc ») : rien n'a été changé");
        }
        vet(s, me, op.rows().iter()).map_err(|e| (403, e))?;
        let packs = |db: &Database| db.all_packs().flat_map(|p| p.before.iter().chain(&p.between).chain(&p.after)).cloned().collect::<Vec<_>>();
        let story = if let NewsOp::Points { story, .. } = &op { Some(*story) } else { None };
        let before = matches!(op, NewsOp::Pack { .. }).then(|| packs(self));
        let res = self.news_do(op, now, place);
        // Points réglés à distance sur une info ou une ligne d'habillage : le même fichier les prend partout.
        if res.is_ok() {
            let mut set: Vec<PlaylistItem> = self.bulletins.iter().flat_map(|b| &b.stories).filter(|s| Some(s.id) == story).map(|s| s.item("")).collect();
            if let Some(old) = before {
                let touched = |i: &PlaylistItem| old.iter().any(|o| o.uid == i.uid && o.path == i.path && (!crate::csv_io::same_marks(&o.marks, &i.marks) || (o.fade_out - i.fade_out).abs() > 0.005));
                set.extend(packs(self).into_iter().filter(|i| i.song_id.is_none() && touched(i)));
            }
            for it in set {
                let may = crate::model::May { jingles: me.songs.edit, ads: me.ads.edit, news: true, songs: me.songs.edit };
                for old in self.share_points(&it, may) {
                    self.spread_points(&it.path, &old, &it.marks, it.fade_out);
                }
            }
        }
        s.news.clone_from(&self.bulletins);
        res
    }

    /// Répond aux demandes ; `place` : où mettre un agenda à diffuser tout de suite. Rend ce qui a changé, à noter au journal, et par qui.
    pub fn news_serve(&mut self, state: &Mutex<RemoteState>, asks: Vec<NewsAsk>, place: usize) -> Vec<(String, String)> {
        let mut said = vec![];
        for a in asks {
            let Ok(mut s) = state.lock() else { return said };
            let res = self.news_ask(&mut s, a.op, &a.me, crate::ntp::now().naive_local(), place);
            drop(s);
            let _ = a.done.send(res.map(|(v, what)| {
                if !what.is_empty() {
                    said.push((what, a.me.username.clone()));
                }
                v
            }));
        }
        said
    }
}

impl App {
    pub fn news_asks(&mut self, state: &Mutex<RemoteState>, asks: Vec<NewsAsk>) {
        if asks.is_empty() {
            return;
        }
        let place = self.engine.next_place(&self.db.queue);
        let said = self.db.news_serve(state, asks, place);
        for (what, who) in &said {
            crate::logger::log("NEWS", &format!("À distance, par {who} : {what}"));
            self.status = tf!("Agenda / News : changement fait à distance par {who}");
        }
        if said.is_empty() {
            return;
        }
        // Une insertion commencée dans l'habillage d'un agenda supprimé n'a plus de place.
        if self.w.spot.sel_packaging.is_some_and(|id| self.db.all_packs().all(|p| p.id != id)) {
            (self.w.spot.sel_packaging, self.w.insert_ad_slot) = (None, None);
        }
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automix::Points;
    use crate::command::Command;

    fn me(add: bool, edit: bool, delete: bool, live: bool) -> MeReply {
        let non = Perm { add: false, edit: false, delete: false };
        MeReply { username: "Léa".into(), is_admin: false, playlists: non, songs: non, ads: non, news: Perm { add, edit, delete }, live, ai: false, only: vec![], reads: Default::default() }
    }

    fn ask(db: &mut Database, me: &MeReply, op: Value) -> Result<Value, u16> {
        let op: NewsOp = serde_json::from_value(op).unwrap();
        let now = chrono::NaiveDate::from_ymd_opt(2026, 12, 28).unwrap().and_hms_opt(12, 0, 0).unwrap();
        db.news_ask(&mut RemoteState::default(), op, me, now, 0).map(|r| r.0).map_err(|e| e.0)
    }

    fn list(db: &mut Database) -> Value {
        ask(db, &me(false, false, false, false), json!({ "op": "list", "rev": 0 })).unwrap()
    }

    #[test]
    fn ajout_modification_suppression() {
        let mut db = Database { next_id: 100, ..Default::default() };
        let all = me(true, true, true, false);
        let id = ask(&mut db, &all, json!({ "op": "create", "name": " Agenda " })).unwrap()["id"].as_u64().unwrap();
        ask(&mut db, &all, json!({ "op": "create", "name": "Agenda" })).unwrap();
        assert_eq!(db.bulletins.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["Agenda", "Agenda 2"]);
        let story = json!({ "id": 0, "title": "Brocante", "path": "a.mp3", "duration": 9.0, "from_date": "2026-12-28", "days": [true, false, false, false, false, false, false] });
        let sid = ask(&mut db, &all, json!({ "op": "story", "news": id, "story": story })).unwrap()["id"].as_u64().unwrap();

        // Rien de neuf : la liste n'est pas renvoyée.
        let l = list(&mut db);
        assert!(ask(&mut db, &all, json!({ "op": "list", "rev": l["rev"] })).unwrap()["news"].is_null());
        let seen = &l["news"][0]["stories"][0];
        let mut s = seen["story"].clone();
        s["title"] = json!("Brocante d'hiver");
        // RT One calcule les points pendant ce temps : ce n'est pas un conflit, et ils restent.
        let there = &mut db.bulletins[0].stories[0];
        (there.marks, there.points) = (Marks { start: 0.4, end: 8.5, ..Default::default() }, Points::Done);
        let put = json!({ "op": "story", "news": id, "rev": seen["rev"], "story": s });
        ask(&mut db, &all, put.clone()).unwrap();
        let there = &db.bulletins[0].stories[0];
        assert_eq!((there.title.as_str(), there.marks.end, there.points, there.days[1]), ("Brocante d'hiver", 8.5, Points::Done, false));
        // Changée entre-temps : refusé, rien n'est écrasé.
        assert_eq!(ask(&mut db, &all, put), Err(409));
        // Une date de fin passée ferait disparaître l'info aussitôt.
        let old = json!({ "id": 0, "title": "X", "to_date": "2026-12-27" });
        assert_eq!(ask(&mut db, &all, json!({ "op": "story", "news": id, "story": old })), Err(400));

        let marks = json!({ "start": 1.0, "intro": 0.0, "refrain_in": 0.0, "refrain_out": 0.0, "outro": 0.0, "end": 8.0 });
        let pts = |path: &str| json!({ "op": "points", "news": id, "story": sid, "path": path, "marks": marks, "fade_out": 1.5 });
        assert_eq!(ask(&mut db, &all, pts("b.mp3")), Err(409));
        ask(&mut db, &all, pts("a.mp3")).unwrap();
        assert_eq!((db.bulletins[0].stories[0].marks.start, db.bulletins[0].stories[0].fade_out), (1.0, 1.5));

        let two = db.bulletins[1].id;
        ask(&mut db, &all, json!({ "op": "copy_story", "news": id, "story": sid, "to": two })).unwrap();
        ask(&mut db, &all, json!({ "op": "copy_story", "news": id, "story": sid, "to": id })).unwrap();
        ask(&mut db, &all, json!({ "op": "move_story", "news": id, "story": sid, "to": 9 })).unwrap();
        assert!(db.bulletins[1].stories.len() == 1 && db.bulletins[0].stories[1].id == sid);
        ask(&mut db, &all, json!({ "op": "drop_story", "news": id, "story": sid })).unwrap();
        assert_eq!(ask(&mut db, &all, json!({ "op": "drop_story", "news": id, "story": sid })), Err(404));
        ask(&mut db, &all, json!({ "op": "copy", "id": id })).unwrap();
        ask(&mut db, &all, json!({ "op": "delete", "id": id })).unwrap();
        assert_eq!(db.bulletins.len(), 2);
        assert_eq!(ask(&mut db, &all, json!({ "op": "rename", "id": id, "name": "Z" })), Err(404));
    }

    /// Un collègue est passé entre-temps : rien ne se supprime ni ne se déplace à l'aveugle.
    #[test]
    fn collegue_passe_avant() {
        let mut db = Database { next_id: 100, ..Default::default() };
        let all = me(true, true, true, false);
        let id = db.add_bulletin("Flash");
        db.bulletins[0].stories = [50, 51, 52].map(|k| Story { id: k, title: format!("I{k}"), ..Default::default() }).into();
        let l = list(&mut db);
        let revs: Vec<u64> = l["news"][0]["stories"].as_array().unwrap().iter().map(|s| s["rev"].as_u64().unwrap()).chain([l["news"][0]["pack_rev"].as_u64().unwrap()]).collect();
        db.bulletins[0].stories[1].title = "Mis à jour".into();
        assert_eq!(ask(&mut db, &all, json!({ "op": "drop_story", "news": id, "story": 51, "rev": revs[1] })), Err(409));
        assert_eq!(ask(&mut db, &all, json!({ "op": "delete", "id": id, "seen": revs })), Err(409));
        // Une info ajoutée au début : 50 va quand même devant 52.
        db.bulletins[0].stories.insert(0, Story { id: 49, ..Default::default() });
        ask(&mut db, &all, json!({ "op": "move_story", "news": id, "story": 50, "to": 1, "before": 52 })).unwrap();
        assert_eq!(db.bulletins[0].stories.iter().map(|s| s.id).collect::<Vec<_>>(), [49, 51, 50, 52]);
        ask(&mut db, &all, json!({ "op": "drop_story", "news": id, "story": 50, "rev": revs[0] })).unwrap();
        assert_eq!(db.bulletins[0].stories.len(), 3);
    }

    #[test]
    fn droits_et_sons() {
        let mut db = Database { next_id: 100, ..Default::default() };
        let id = db.add_bulletin("Flash");
        db.bulletins[0].stories.push(Story { id: 50, title: "I".into(), path: "D:/Agenda/i.mp3".into(), ..Default::default() });
        let l = list(&mut db);
        let story = |path: &str, sid: u64| json!({ "op": "story", "news": id, "rev": l["news"][0]["stories"][0]["rev"], "story": { "id": sid, "title": "J", "path": path } });
        let drop = json!({ "op": "drop_story", "news": id, "story": 50 });
        let (add, edit, delete) = (me(true, false, false, false), me(false, true, false, false), me(false, false, true, false));
        assert_eq!((ask(&mut db, &edit, story("", 0)), ask(&mut db, &add, story("", 50)), ask(&mut db, &add, drop.clone())), (Err(403), Err(403), Err(403)));
        assert_eq!(ask(&mut db, &me(true, true, true, false), json!({ "op": "now", "id": id })), Err(403));
        // Un fichier que RT One ne connaît pas n'entre pas ; celui d'une info, si.
        for p in ["C:/Windows/Media/tada.wav", "\\\\pirate\\partage\\a.mp3"] {
            assert_eq!(ask(&mut db, &add, story(p, 0)), Err(403), "{p}");
        }
        ask(&mut db, &add, story("D:/Agenda/i.mp3", 0)).unwrap();
        ask(&mut db, &edit, story("D:/Agenda/i.mp3", 50)).unwrap();
        ask(&mut db, &delete, drop).unwrap();
        assert_eq!(db.bulletins[0].stories.len(), 1);

        // Habillage : une action réservée est refusée, sauf si RT One l'y a déjà mise.
        let row = PlaylistItem { uid: 7, kind: ItemKind::Command, command: Some(Command::ClearQueue), ..Default::default() };
        let pack = |v: &Value| json!({ "op": "pack", "news": id, "rev": v["news"][0]["pack_rev"], "before": [row], "between": [], "after": [{ "kind": "Jingle", "title": "Fin", "path": "fin.mp3" }] });
        let v = list(&mut db);
        assert_eq!(ask(&mut db, &edit, pack(&v)), Err(403));
        db.bulletins[0].pack.before.push(row.clone());
        assert_eq!(ask(&mut db, &edit, pack(&v)), Err(409), "changé dans RT One");
        let v = list(&mut db);
        ask(&mut db, &edit, pack(&v)).unwrap();
        let p = &db.bulletins[0].pack;
        assert!(p.before[0].uid == 7 && p.after[0].uid > 100 && p.after[0].title == "Fin");
    }
}
