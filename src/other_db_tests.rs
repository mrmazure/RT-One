use super::*;
use crate::csv_io::{add_jingles, apply_import, CsvImportMode, CsvImportSource};
use crate::model::Database;

/// Un fichier de test dans un dossier à lui.
fn file(name: &str, data: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rtone-other-{}-{}", std::process::id(), name.replace('.', "-")));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p
}

fn load(name: &str, data: &str) -> Found {
    let p = file(name, data.as_bytes());
    let f = read(&[p.clone()], 2.0).unwrap();
    let _ = std::fs::remove_dir_all(p.parent().unwrap());
    f
}

fn points(s: &Song) -> [f64; 8] {
    let m = &s.marks;
    [m.start, m.intro, m.refrain_in, m.refrain_out, m.outro, m.end, m.fade_in, s.fade_out]
}

fn near(a: [f64; 8], b: [f64; 8]) {
    assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.0015), "{a:?} au lieu de {b:?}");
}

/// Colonnes prises dans CREATE TABLE, virgules décimales, textes avec apostrophe, virgule, point-virgule et parenthèse.
#[test]
fn radiodj_sql() {
    let f = load("a.sql", r#"-- d'une sauvegarde ; de test
/*!40101 SET NAMES utf8mb4 */;
CREATE TABLE IF NOT EXISTS `subcategory` (`ID` int(11) NOT NULL, `parentid` int, `name` varchar(100) DEFAULT 'x,y)', PRIMARY KEY (`ID`), KEY `n` (`name`)) ENGINE=InnoDB;
CREATE TABLE `songs` (`ID` int, `path` varchar(255), `enabled` int(1), `date_played` datetime, `song_type` tinyint(2), `id_subcat` int, `id_genre` int, `weight` double(11,1), `duration` double, `original_duration` double, `cue_times` varchar(255), `rating` int, `artist` varchar(255), `title` varchar(255), `year` varchar(4), PRIMARY KEY (`ID`));
INSERT INTO `history` VALUES (1,'pas lu; (');
INSERT INTO `subcategory` VALUES (3,1,'Gold');
INSERT INTO `songs` VALUES (1,'D:\\M\\L\'été; (live).mp3',1,'2026-12-28 14:22:10',0,3,9,80.0,232.9,234.5,'&sta=0,450090&int=4,90&hin=129,3&hou=139,4&xta=233,005&end=233,703&fin=0&fou=0,6976',4,'Zoé','L''été; (live), NULL','1900'),
(2,'D:\\J\\Top.wav',0,'2002-01-01 00:00:01',1,3,0,50.0,5,5,'&',0,'','Top',NULL),
(3,'D:\\P\\Pub.wav',1,NULL,4,0,0,50.0,20,20,'&',0,'','Pub',''),(4,'http://x',1,NULL,5,0,0,50,0,0,'&',0,'','Flux','');"#);
    assert_eq!((f.soft, f.songs.len(), f.jingles.len(), f.ads, f.others), (Soft::RadioDj, 1, 1, 1, 1));
    let s = &f.songs[0];
    assert_eq!((s.path.as_str(), s.artist.as_str(), s.title.as_str()), ("D:\\M\\L'été; (live).mp3", "Zoé", "L'été; (live), NULL"));
    assert_eq!((s.style.as_str(), s.year, s.rating, s.weight), ("Gold", 0, 8, 8));
    near(points(s), [0.45, 4.9, 129.3, 139.4, 0.0, 233.005, 0.0, 0.698]);
    assert!(s.last_play > 0 && s.enabled);
    let j = &f.jingles[0];
    assert_eq!((j.title.as_str(), j.family.as_str(), j.enabled, j.marks.end), ("Top", "Gold", false, 0.0));
}

/// Vrai format des enchaînements de SAM : points en millisecondes, négatifs depuis la fin.
#[test]
fn sam_sql() {
    let row = |id: u32, t: &str, x: &str| format!("INSERT INTO songlist (ID, filename, songtype, duration, artist, title, xfade, rating, weight, info) VALUES ({id}, 'C:\\\\m\\\\{id}.mp3', '{t}', 241000, 'A', 'T{id}', '{x}', 0, 50, 'note');\n");
    let sql = [
        row(1, "S", "&x=-3000&fie=1&fit=1042&fil=80&foe=1&fot=1146&fol=90"),
        row(2, "S", "&c=1232&e=239788&i=25425&o=235141"),
        row(3, "S", ""),
        row(4, "J", ""),
        row(5, "A", ""),
    ];
    let f = load("s.sql", &sql.concat());
    assert_eq!((f.soft, f.songs.len(), f.jingles.len(), f.ads), (Soft::Sam, 3, 1, 1));
    near(points(&f.songs[0]), [0.0, 0.0, 0.0, 0.0, 0.0, 238.0, 1.042, 1.146]);
    near(points(&f.songs[1]), [1.232, 25.425, 0.0, 0.0, 235.141, 239.788, 0.0, 0.0]);
    near(points(&f.songs[2]), [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0]);
    assert_eq!((f.songs[0].rating, f.songs[0].weight, f.songs[0].comment.as_str()), (0, 5, "note"));
}

/// Plusieurs prises : la première qui peut passer. Une macro n'est pas une chanson.
#[test]
fn rivendell_sql() {
    let f = load("r.sql", "INSERT INTO CART (NUMBER,TYPE,GROUP_NAME,TITLE,ARTIST,YEAR) VALUES (1,1,'MUSIC','T','A','2018-01-01'),(2,2,'MACROS','M','',NULL),(3,1,'JINGLES','J','',NULL);
        INSERT INTO CUTS (CUT_NAME,CART_NUMBER,LENGTH,VALIDITY,MON,START_DAYPART,END_DAYPART,START_POINT,END_POINT,SEGUE_START_POINT,SEGUE_END_POINT,TALK_START_POINT,TALK_END_POINT,HOOK_START_POINT,HOOK_END_POINT,DESCRIPTION) VALUES
        ('000001_002',1,182850,2,'N','22:00:00','06:00:00',350,183200,180800,183200,350,12400,-1,-1,'B'),('000001_001',1,1,0,'Y',NULL,NULL,-1,-1,-1,-1,-1,-1,-1,-1,'A'),
        ('000003_001',3,5000,2,'Y',NULL,NULL,0,5000,-1,-1,-1,-1,-1,-1,'un'),('000003_002',3,6000,2,'Y',NULL,NULL,0,6000,-1,-1,-1,-1,-1,-1,'deux');");
    assert_eq!((f.soft, f.songs.len(), f.jingles.len()), (Soft::Rivendell, 1, 2));
    let s = &f.songs[0];
    assert_eq!((s.path.as_str(), s.year, s.duration, s.days[0], s.days[1]), ("/var/snd/000001_002.wav", 2018, 183.2, false, true));
    assert!(s.hours[23] && s.hours[5] && !s.hours[6] && !s.hours[21]);
    near(points(s), [0.35, 12.4, 0.0, 0.0, 0.0, 180.8, 0.0, 2.4]);
    assert_eq!(f.jingles[1].title, "J - deux");
}

/// L'export CSV d'AzuraCast, et sa liste de fichiers en JSON : le réglage de la personne passe avant le calcul.
#[test]
fn azuracast_csv_json() {
    let f = load("a.csv", "id,unique_id,song_id,path,title,artist,album,genre,lyrics,isrc,playlists,length,amplify,cue_in,cue_out,cross_start_next,fade_in,fade_out,custom_field_year\n1,u,s,\"hits/A, B.mp3\",\"T\"\"x\",A,Al,Pop,\"une\nligne\",,\"Matin; Soir\",184.5,-1,0.35,183.2,180.8,,2.4,2018\n2,u,s,Pub/x.mp3,P,,,,,,,20,,,,,,,\n");
    assert_eq!((f.soft, f.songs.len(), f.ads, f.present), (Soft::AzuraCast, 1, 1, 0));
    let s = &f.songs[0];
    assert_eq!((s.path.as_str(), s.title.as_str(), s.style.as_str(), s.genre3.as_str(), s.year), ("hits/A, B.mp3", "T\"x", "Matin", "Soir", 2018));
    near(points(s), [0.35, 0.0, 0.0, 0.0, 0.0, 180.8, 0.0, 2.4]);
    let f = load("a.json", r#"{"rows":[{"path":"x/b.mp3","type":"media","media":{"title":"T","artist":"A","length":100,"playlists":[{"id":1,"name":"Nuit"}],"extra_metadata":{"cue_in":"1.5","cue_out":null},"computed_auto_cue":{"cue_in":0.2,"cue_out":99,"fade_out":3}}}]}"#);
    near(points(&f.songs[0]), [1.5, 0.0, 0.0, 0.0, 0.0, 96.0, 0.0, 3.0]);
    assert_eq!((f.songs[0].path.as_str(), f.songs[0].style.as_str()), ("x/b.mp3", "Nuit"));
}

/// Fiches relevées sur le forum de mAirList : secondes, ou dix-millionièmes de seconde dans les anciennes versions.
#[test]
fn mairlist_xml_deux_unites() {
    let f = load("p.mlp", r#"<Playlist><PlaylistItem Class="File" State="Normal"><Filename>E:\M\Ashe - Another Man's Jeans.flac</Filename><Title>Another Man's Jeans</Title><Artist>Ashe &amp; Co</Artist><Type>Music</Type><Duration>165.068</Duration>
        <Attributes><Item><Name>Year</Name><Value>2022</Value></Item><Item><Name>Genre</Name><Value>Alternative</Value></Item></Attributes>
        <Markers><Marker Type="CueIn" Position="0.002"/><Marker Type="FadeOut" Position="164.193"/><Marker Type="CueOut" Position="164.401"/></Markers></PlaylistItem>
        <PlaylistItem Class="File"><Title>NEWSBED</Title><Duration>1370906066</Duration><CueData><CueDataItem Position="221428" Class="Marker" Type="CueIn" /><CueDataItem Position="1332975006" Type="FadeOut" /><CueDataItem Position="1366461181" Type="CueOut" /></CueData><Filename>D:\N\NEWSBED.mp3</Filename></PlaylistItem>
        <PlaylistItem Class="Break"><Title>Pause</Title></PlaylistItem></Playlist>"#);
    assert_eq!((f.soft, f.songs.len()), (Soft::MAirList, 2));
    assert_eq!((f.songs[0].artist.as_str(), f.songs[0].year, f.songs[0].genre.as_str()), ("Ashe & Co", 2022, "Alternative"));
    near(points(&f.songs[0]), [0.002, 0.0, 0.0, 0.0, 0.0, 164.193, 0.0, 0.208]);
    near(points(&f.songs[1]), [0.022, 0.0, 0.0, 0.0, 0.0, 133.298, 0.0, 3.349]);
    // Fichier compagnon sans chemin : la chanson est à côté.
    let f = load("Titre.mp3.mmd", r#"<PlaylistItem Class="File"><Title>T</Title></PlaylistItem>"#);
    assert_eq!(crate::files::name(&f.songs[0].path), "Titre.mp3");
}

/// Export PostgreSQL : données après COPY, tables non lues passées.
#[test]
fn mairlist_postgres() {
    let f = load("m.sql", "--\n-- PostgreSQL database dump\n--\nCREATE FUNCTION public.f() RETURNS int AS $$ select 'x; $$ LANGUAGE sql;\nCREATE TABLE public.items (\n    idx integer NOT NULL,\n    title character varying(255)\n);\nCOPY public.log (id, t) FROM stdin;\n1\tl'a;\n2\t(\n\\.\n\nCOPY public.items (idx, title, artist, filename, type, duration) FROM stdin;\n7\tL'été\tA\tMusik\\\\a.mp3\tMusic\t\\N\n\\.\nCOPY public.item_attributes (item, name, value) FROM stdin;\n7\tGenre\tPop\n\\.\nCOPY public.folders (idx, name) FROM stdin;\n1\tHits\n\\.\nCOPY public.item_folders (item, folder) FROM stdin;\n7\t1\n\\.\n");
    let s = &f.songs[0];
    assert_eq!((s.title.as_str(), s.path.as_str(), s.genre.as_str(), s.style.as_str()), ("L'été", "Musik\\a.mp3", "Pop", "Hits"));
}

/// Un « & » seul ne fait pas perdre le reste ; « 03:04 » a perdu ses décimales, le point Next non.
#[test]
fn radioboss_xml_tolerant() {
    let f = load("r.xml", r#"<?xml version='1.0'?><PLAYER><TRACK ARTIST="A & B" TITLE="T > U" FILENAME="D:\a.mp3" DURATION="03:04" INTRO="12.40" MIX="184.30" FADEOUT="2.40" RATING="9" /><TRACK FILENAME="D:\Zed - Nom.mp3" DURATION="1:00"/></PLAYER>"#);
    let s = &f.songs[0];
    assert_eq!((s.artist.as_str(), s.title.as_str(), s.rating, s.duration), ("A & B", "T > U", 9, 184.3));
    near(points(s), [0.0, 12.4, 0.0, 0.0, 0.0, 184.3, 0.0, 2.4]);
    assert_eq!((f.songs[1].artist.as_str(), f.songs[1].title.as_str()), ("Zed", "Nom"));
}

/// Une fiche déjà là garde ce que l'autre logiciel ne sait pas ; deux versions d'un titre restent deux fiches.
#[test]
fn import_dans_la_base() {
    let m = |end: f64| Marks { start: 0.5, end, ..Default::default() };
    let mut db = Database { songs: vec![], jingles: vec![], next_id: 100, ..Default::default() };
    db.songs.push(Song { id: 1, artist: "A".into(), title: "T".into(), path: "E:\\ici\\t.mp3".into(), rating: 9, weight: 3, category: "Gold".into(), hitlist: true, duration: 100.0, marks: m(90.0), ..Default::default() });
    let inc = |file: &str, end: f64| Song { artist: "A".into(), title: "T".into(), path: format!("D:\\la\\{file}"), album: "Al".into(), duration: 100.0, marks: m(end), fade_out: 1.0, ..blank() };
    let src = CsvImportSource::Other(Soft::RadioBoss);
    let new = || vec![inc("long.mp3", 95.0), inc("t.mp3", 80.0)];
    assert_eq!(apply_import(&mut db, new(), CsvImportMode::Points, src, false, false), (0, 1, 0), "deux versions, une seule fiche");
    db.songs[0].marks = m(90.0);
    assert_eq!(apply_import(&mut db, new(), CsvImportMode::Merge, src, true, false), (1, 1, 1));
    let s = db.songs.iter().find(|s| s.id == 1).unwrap();
    assert_eq!((s.path.as_str(), s.rating, s.weight, s.category.as_str(), s.hitlist, s.album.as_str(), s.marks.end), ("E:\\ici\\t.mp3", 9, 3, "Gold", true, "Al", 90.0));
    let s = db.songs.iter().find(|s| s.id != 1).unwrap();
    assert_eq!((s.rating, s.weight, s.points), (5, 5, crate::automix::Points::Done));
    // Une deuxième fois : rien de plus.
    assert_eq!(apply_import(&mut db, new(), CsvImportMode::Merge, src, true, false).0, 0);
    apply_import(&mut db, new(), CsvImportMode::Replace, src, true, false);
    let s = db.songs.iter().find(|s| s.id == 1).unwrap();
    assert_eq!((db.songs.len(), s.rating, s.category.as_str(), s.hitlist), (2, 9, "Gold", true));
    let j = || vec![Jingle { path: "D:/j.wav".into(), ..Default::default() }, Jingle { path: "D:\\J.wav".into(), ..Default::default() }];
    assert_eq!((add_jingles(&mut db, j()), add_jingles(&mut db, j())), (1, 0));
}

#[test]
fn fichiers_retrouves() {
    let p = file("chercher.txt", b"");
    let dir = p.parent().unwrap().to_path_buf();
    for f in ["Gold/a.mp3", "Hits/a.mp3", "b.mp3"] {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), b"x").unwrap();
    }
    let here = dir.join("b.mp3").to_string_lossy().into_owned();
    let l = relocate(&["D:\\Musique\\Hits\\A.mp3".into(), "gold/a.mp3".into(), here, "D:\\x\\absent.mp3".into(), "x/absent.mp3".into()], &dir);
    let end = |i: usize| l[i].as_ref().map(|s| s.replace('\\', "/"));
    assert!(end(0).unwrap().ends_with("Hits/a.mp3") && end(1).unwrap().ends_with("Gold/a.mp3"));
    assert_eq!((end(2), end(3)), (None, None));
    assert!(end(4).unwrap().ends_with("x/absent.mp3"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Tous les modèles d'un dossier. `RT_MODELES` : ce dossier.
#[test]
#[ignore]
fn releve_modeles() {
    fn go(d: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() { go(&e.path(), out) } else { out.push(e.path()) }
        }
    }
    let mut all = vec![];
    go(Path::new(&std::env::var("RT_MODELES").unwrap()), &mut all);
    for p in all {
        println!("\n== {}", p.display());
        match read(&[p], 2.0) {
            Ok(f) => {
                println!("{} : {} chansons, {} jingles, {} pubs, {} autres", f.soft.name(), f.songs.len(), f.jingles.len(), f.ads, f.others);
                for s in &f.songs {
                    println!("  {} | {} | {} | {}/{}/{} | {} | {} | n{} p{} {} {:.1}s x{} {:?}", s.artist, s.title, s.path, s.genre, s.style, s.genre3, s.language, s.year, s.rating, s.weight, s.bpm, s.duration, s.plays, points(s));
                }
                for j in &f.jingles {
                    println!("  J {} | {} | {} | {:?} {}", j.title, j.family, j.path, j.marks, j.fade_out);
                }
            }
            Err(e) => println!("ERREUR {e}"),
        }
    }
}
