//! Défauts trouvés à l'audit du 29 décembre 2026, rejoués sans sortie de son.

use super::*;

fn it(kind: ItemKind, title: &str, end: f64) -> PlaylistItem {
    // N'importe quel fichier présent : rien n'est lu.
    let path = std::env::current_exe().unwrap().to_string_lossy().to_string();
    PlaylistItem { kind, title: title.into(), path, points: crate::automix::Points::Done, marks: Marks { end, ..Default::default() }, ..Default::default() }
}

fn song(title: &str, end: f64) -> PlaylistItem {
    it(ItemKind::Song, title, end)
}

fn news(title: &str) -> PlaylistItem {
    PlaylistItem { news: Some(crate::news::NewsRef { news: 5, block: 1, story: 0, gap: false }), ..it(ItemKind::File, title, 30.0) }
}

/// Moteur en automatique, avec cette file.
fn start(q: Vec<PlaylistItem>) -> (Engine, Database, Audio) {
    let mut db = Database { next_id: 1000, ..Default::default() };
    db.settings.default_fade = 0.0;
    (db.settings.sequences_enabled, db.settings.playlists_enabled) = (false, false);
    db.queue = numbered(&mut db, q);
    let mut e = Engine::new();
    e.set_mode(Mode::Automatic);
    (e, db, Audio::new(true, ""))
}

fn numbered(db: &mut Database, q: Vec<PlaylistItem>) -> Vec<PlaylistItem> {
    q.into_iter().map(|i| PlaylistItem { uid: db.new_id(), ..i }).collect()
}

/// Fait tourner le moteur jusqu'à ce que `done` soit vrai, dix secondes au plus. Rend les titres passés, un par départ.
fn run(e: &mut Engine, db: &mut Database, a: &Audio, done: impl Fn(&Engine, &[String]) -> bool) -> Vec<String> {
    let (mut last, mut seen, t0) = (None, vec![], Instant::now());
    while !done(e, &seen) && t0.elapsed().as_secs() < 10 {
        e.tick(db, a, &|_, _| 0.0);
        if let Some(c) = e.current() {
            if last != Some(c.item.uid) {
                last = Some(c.item.uid);
                seen.push(c.item.title.clone());
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    seen
}

fn on_air(e: &Engine, _: &[String]) -> bool {
    e.current().is_some()
}

fn titles(q: &[PlaylistItem]) -> Vec<&str> {
    q.iter().map(|i| i.title.as_str()).collect()
}

/// Écran publicitaire prêt pour la file, avec ses spots de 30 s.
fn ads(e: &mut Engine, db: &mut Database, id: u64, spots: &[u64]) -> Vec<PlaylistItem> {
    for s in spots {
        let p = it(ItemKind::Spot, "", 30.0).path;
        db.spots.push(Spot { id: *s, title: format!("P{s}"), path: p, position: 3, duration: 30.0, marks: Marks { end: 30.0, ..Default::default() }, points: crate::automix::Points::Done, ..Default::default() });
    }
    let seq = Sequence { id, title: format!("SEQ{id}"), spot_ids: spots.to_vec(), enabled: true, time: 80_000, ..Default::default() };
    db.sequences.push(seq.clone());
    e.build_sequence_items(db, &seq, "2027-01-04", 10, 0)
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2027, 1, 4).unwrap()
}

fn event(action: EventAction, timing: EventTiming) -> Event {
    Event { id: 9, name: "EV".into(), enabled: true, time: 36_000, action, timing, ..Default::default() }
}

/// Écran commencé, puis A et B : rien ne s'y glisse.
#[test]
fn rien_dans_un_ecran_commence() {
    let list = SavedPlaylist { id: 77, title: "PL".into(), items: vec![song("L", 30.0)], ..Default::default() };
    let file = it(ItemKind::Song, "", 1.0).path;
    let acts = [
        EventAction::PlayFile(file),
        EventAction::LoadPlaylist { id: 77, insert: QueueInsert::Front },
        EventAction::LoadSequence(22),
        EventAction::Run(vec![Command::Load { id: 77, name: "PL".into(), at: crate::command::Place::Front }]),
    ];
    for act in acts {
        let (mut e, mut db, a) = start(vec![]);
        ads(&mut e, &mut db, 22, &[8]);
        let mut q = ads(&mut e, &mut db, 11, &[1, 2, 3]);
        let after = numbered(&mut db, vec![song("A", 30.0), song("B", 30.0)]);
        q.extend(after);
        (db.queue, db.playlists, db.settings.sequences_enabled) = (q, vec![list.clone()], true);
        run(&mut e, &mut db, &a, |e, _| e.ads_on_air() == Some(11) && e.current().is_some_and(|d| d.item.kind == ItemKind::Spot));
        let left: Vec<String> = titles(&db.queue).iter().take_while(|t| t.contains("- P")).map(|t| t.to_string()).collect();
        assert_eq!(left.len(), 2, "deux publicités attendent");
        e.run_event(&mut db, &a, &event(act.clone(), EventTiming::First));
        assert_eq!(titles(&db.queue)[..2], left[..], "{act:?}");
        assert!(titles(&db.queue).ends_with(&["A", "B"]) && db.queue.len() > 4, "{act:?} : {:?}", titles(&db.queue));
    }
}

/// Une playlist programmée ne supprime pas la fin d'un flash d'informations commencé.
#[test]
fn agenda_commence_va_au_bout() {
    let (mut e, mut db, a) = start(vec![news("I1"), news("I2"), news("I3"), song("A", 30.0)]);
    db.settings.playlists_enabled = true;
    run(&mut e, &mut db, &a, on_air);
    db.playlists = vec![SavedPlaylist { id: 7, title: "PL".into(), scheduled: true, start_minute: 600, days: vec![true; 7], items: vec![song("L", 30.0)], ..Default::default() }];
    e.schedule_day(&mut db, &a, day(), 36_001, false);
    assert_eq!(titles(&db.queue), ["I2", "I3", "L"]);
    // Une place demandée au milieu passe derrière.
    assert_eq!((e.next_place(&db.queue), e.free_place(&db.queue, 1), e.free_place(&db.queue, 3)), (2, 2, 3));
}

/// « Répétition » : la chanson revient, même quand une voix attend derrière elle, et toujours entière.
#[test]
fn repetition_avant_la_voix() {
    for outro in [0.0, 0.2] {
        let mut s = song("A", 0.4);
        s.marks.outro = outro;
        let (mut e, mut db, a) = start(vec![s, it(ItemKind::VoiceTrack, "V", 0.4), song("B", 0.4)]);
        e.repeat = true;
        let seen = run(&mut e, &mut db, &a, |_, s| s.len() > 2);
        assert_eq!(seen, ["A", "A", "A"], "outro {outro}");
        assert_eq!(titles(&db.queue), ["V", "B"]);
    }
    let mut s = song("A", 0.6);
    s.marks.intro = 0.3;
    let (mut e, mut db, a) = start(vec![s]);
    (e.repeat, e.skip_intro) = (true, true);
    run(&mut e, &mut db, &a, on_air);
    e.skip_intro = false;
    run(&mut e, &mut db, &a, |_, s| s.len() > 1);
    assert_eq!(e.current().map(|d| d.item.marks.start), Some(0.0));
}

/// « Boucle Intro » enclenchée après l'intro : la chanson ne revient pas en arrière.
#[test]
fn boucle_intro_trop_tard() {
    let mut s = song("A", 30.0);
    s.marks.intro = 0.2;
    let (mut e, mut db, a) = start(vec![s]);
    run(&mut e, &mut db, &a, |e, _| e.current().is_some_and(|d| d.pos() > 0.5));
    let was = e.current().unwrap().pos();
    e.loop_intro = true;
    let t0 = Instant::now();
    run(&mut e, &mut db, &a, |_, _| t0.elapsed().as_millis() > 100);
    assert!(e.current().unwrap().pos() >= was);
}

/// Une séquence programmée et une séquence demandée par un événement à la même seconde passent toutes les deux.
#[test]
fn sequence_et_evenement_ensemble() {
    let (mut e, mut db, a) = start(vec![song("A", 60.0), song("B", 60.0)]);
    db.settings.sequences_enabled = true;
    run(&mut e, &mut db, &a, on_air);
    ads(&mut e, &mut db, 11, &[1]);
    ads(&mut e, &mut db, 12, &[2]);
    (db.sequences[0].time, db.sequences[0].timing) = (36_000, EventTiming::First);
    db.events = vec![event(EventAction::LoadSequence(12), EventTiming::Last)];
    e.schedule_day(&mut db, &a, day(), 36_001, false);
    let q = titles(&db.queue);
    assert!(["- P1", "- P2"].iter().all(|p| q.iter().any(|t| t.ends_with(p))), "{q:?}");
}

/// Une boucle écartée faute de fichiers ne revient pas à la place de celle qu'un événement a chargée depuis.
#[test]
fn boucle_ecartee_oubliee() {
    let (mut e, mut db, a) = start(vec![]);
    let list = |id, t: &str| SavedPlaylist { id, title: t.into(), nonstop: true, items: vec![song(t, 30.0)], ..Default::default() };
    db.playlists = vec![list(1, "VIEILLE"), list(2, "NEUVE")];
    e.park_loop(db.playlists[0].clone());
    e.run_event(&mut db, &a, &event(EventAction::LoadPlaylist { id: 2, insert: QueueInsert::Replace }, EventTiming::First));
    assert!(e.lost_loop.is_none());
}

/// Deux playlists rattrapées ensemble : celle de l'heure la plus récente reste, qu'elles soient datées ou non.
#[test]
fn deux_playlists_en_retard() {
    for (early, late) in [("", ""), ("2027-01-04", ""), ("", "2027-01-04")] {
        let (mut e, mut db, a) = start(vec![]);
        db.settings.playlists_enabled = true;
        let list = |id, t: &str, s, d: &str| SavedPlaylist { id, title: t.into(), scheduled: true, start_minute: 600, start_second: s, start_date: d.into(), days: vec![true; 7], items: vec![song(t, 30.0)], ..Default::default() };
        db.playlists = vec![list(7, "TOT", 0, early), list(8, "TARD", 40, late)];
        e.schedule_day(&mut db, &a, day(), 36_045, false);
        assert_eq!(titles(&db.queue), ["TARD"], "{early:?} {late:?}");
    }
}

/// Un glisser-déposer entre deux publicités, ou une publicité sortie de son écran : tout revient à sa place.
#[test]
fn ecran_toujours_entier() {
    let (mut e, mut db, _) = start(vec![]);
    let mut q = ads(&mut e, &mut db, 11, &[1, 2, 3]);
    let after = numbered(&mut db, vec![song("A", 1.0), song("B", 1.0)]);
    q.extend(after);
    let want: Vec<String> = titles(&q).iter().map(|t| t.to_string()).collect();
    let n = want.len();
    // B entre deux publicités.
    let mut l = q.clone();
    let b = l.remove(n - 1);
    l.insert(2, b);
    gather_ads(&mut l, None);
    assert_eq!((titles(&l)[..n - 2].to_vec(), titles(&l)[n - 2..].to_vec()), (want[..n - 2].iter().map(String::as_str).collect::<Vec<_>>(), vec!["B", "A"]));
    // La dernière publicité déposée tout à la fin.
    let mut l = q.clone();
    let p = l.remove(n - 3);
    l.push(p);
    gather_ads(&mut l, None);
    assert_eq!(titles(&l), want);
    // Une publicité déposée avant le repère de son écran.
    let mut l = q.clone();
    let p = l.remove(n - 3);
    l.insert(0, p);
    gather_ads(&mut l, None);
    assert_eq!((l[0].kind, l.iter().filter(|i| i.sequence_id == Some(11)).count(), l[n - 2].title.as_str()), (ItemKind::SequenceMarker, n - 2, "A"));
}

/// « Ignorer mix fin » : la chanson va au bout de son fichier au lieu d'enchaîner à son Next, sans toucher à ses points.
#[test]
fn ignorer_mix_fin_va_au_bout() {
    let path = std::env::temp_dir().join(format!("rtone_mix_fin_{}.wav", std::process::id()));
    let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    (0..16_000).for_each(|i| w.write_sample(if i % 20 < 10 { 9000i16 } else { -9000 }).unwrap());
    w.finalize().unwrap();
    let file = |title: &str| PlaylistItem { path: path.to_string_lossy().to_string(), fade_out: 0.3, ..song(title, 0.8) };
    // Position de A au dernier passage avant B ; `off` : le bouton est relâché à cet endroit.
    let leaves = |on: bool, off: f64, refrain: bool, voice: bool| {
        let mut s = file("A");
        s.marks.outro = 0.5;
        if refrain {
            (s.marks.refrain_in, s.marks.refrain_out) = (0.1, 0.6);
        }
        let b = if voice { PlaylistItem { kind: ItemKind::VoiceTrack, ..file("B") } } else { file("B") };
        let (mut e, mut db, a) = start(vec![s, b]);
        (e.ignore_mix_end, e.refrain) = (on, refrain);
        let (mut at, t0) = (0.0, Instant::now());
        while t0.elapsed().as_secs() < 10 {
            e.tick(&mut db, &a, &|_, _| 0.0);
            match e.current() {
                Some(d) if d.item.title == "A" => {
                    at = d.pos();
                    assert!(refrain || d.item.marks.end == 0.8);
                }
                Some(_) => break,
                None => {}
            }
            if at >= off {
                e.ignore_mix_end = false;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        at
    };
    let never = f64::INFINITY;
    let near = |got: f64, want: f64| assert!((got - want).abs() < 0.15, "{got} au lieu de {want}");
    near(leaves(false, never, false, false), 0.8);
    near(leaves(true, never, false, false), 2.0);
    near(leaves(true, never, false, true), 2.0);
    near(leaves(true, 0.4, false, false), 0.8);
    near(leaves(true, 1.2, false, false), 1.2);
    near(leaves(true, never, true, false), 0.6);
    let _ = std::fs::remove_file(&path);
}
