//! Ce qui se lancera ensuite tout seul : prochaine playlist et prochaine publicité, un autre jour s'il le faut.
use crate::model::{Database, SavedPlaylist, Sequence};
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use std::collections::BTreeSet;

/// Le premier de `items` à se lancer après `now`, et son jour. `airs` dit s'il passe un jour donné, `at` son heure en
/// secondes et son rang (à la même heure, le plus haut passe), `from` sa date de début. `full` : il a quelque chose à
/// passer ce jour-là ; plus long à savoir, ce n'est demandé que dans l'ordre des heures, jusqu'au premier.
fn soonest<'a, T>(items: impl Iterator<Item = &'a T> + Clone, now: NaiveDateTime, airs: impl Fn(&T, &str, usize) -> bool, at: impl Fn(&T) -> (u32, u8), from: impl Fn(&T) -> &str, full: impl Fn(&T, NaiveDate) -> bool) -> Option<(NaiveDate, &'a T)> {
    let (today, sod) = (now.date(), now.num_seconds_from_midnight());
    let on = |day: NaiveDate| {
        let (key, wd) = (day.format("%Y-%m-%d").to_string(), day.weekday().num_days_from_monday() as usize);
        let mut l: Vec<&T> = items.clone().filter(|i| (day > today || at(i).0 > sod) && airs(i, &key, wd)).collect();
        l.sort_by_key(|i| (at(i).0, std::cmp::Reverse(at(i).1)));
        l.into_iter().find(|i| full(i, day)).map(|i| (day, i))
    };
    // Huit jours : l'heure d'aujourd'hui peut être passée.
    let week = |d: NaiveDate| d.iter_days().take(8);
    week(today).find_map(on).or_else(|| {
        // Rien d'ici là : ce qui commence plus tard.
        let later: BTreeSet<NaiveDate> = items.clone().filter_map(|i| NaiveDate::parse_from_str(from(i).trim(), "%Y-%m-%d").ok()).filter(|d| *d > today).flat_map(week).collect();
        later.into_iter().find_map(on)
    })
}

/// Prochaine playlist à se lancer d'elle-même. Ni modèle, ni archive, ni date passée.
pub fn playlist(db: &Database, now: NaiveDateTime) -> Option<(NaiveDate, &SavedPlaylist)> {
    soonest(db.playlists.iter(), now, |p, day, wd| p.airs_on(day, wd), |p| (p.start_minute * 60 + p.start_second, p.date_prio()), |p| &p.start_date, |_, _| true)
}

/// Prochaine plage publicitaire où quelque chose passera : à l'antenne, une plage vide est sautée.
pub fn ad(db: &Database, now: NaiveDateTime) -> Option<(NaiveDate, &Sequence)> {
    soonest(db.sequences.iter(), now, |s, day, wd| s.enabled && s.days.get(wd).copied().unwrap_or(true) && crate::engine::date_in(day, &s.start_date, &s.end_date), |s| (s.time, 0), |s| &s.start_date, |s, day| crate::ads_content::totals(&db.sequence_content(s, day, s.time as usize / 3600)).0 > 0)
}

/// « 20:00 » aujourd'hui, « demain 20:00 », puis « 02-01 20:00 ».
pub fn when(day: NaiveDate, today: NaiveDate, time: &str) -> String {
    match (day - today).num_days() {
        0 => time.to_string(),
        1 => tf!("demain {time}"),
        _ => format!("{} {time}", day.format("%d-%m")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PlaylistKind;

    fn day(d: u32) -> NaiveDate {
        // Le 1er juin 2026 est un lundi.
        NaiveDate::from_ymd_opt(2026, 6, d).unwrap()
    }

    #[test]
    fn prochaine_playlist() {
        let pl = |id, h: u32| SavedPlaylist { id, start_minute: h * 60, ..Default::default() };
        let mut db = Database::default();
        let next = |db: &Database, d: u32, h: u32| playlist(db, day(d).and_hms_opt(h, 0, 0).unwrap()).map(|(d, p)| (d.day(), p.id));
        // Un modèle, une archive, une playlist décochée ou finie ne se lancent pas.
        db.playlists = vec![
            SavedPlaylist { kind: PlaylistKind::Template, ..pl(1, 20) },
            SavedPlaylist { kind: PlaylistKind::Archived, ..pl(2, 20) },
            SavedPlaylist { scheduled: false, ..pl(3, 20) },
            SavedPlaylist { start_date: "2026-05-30".into(), ..pl(4, 20) },
        ];
        assert_eq!(next(&db, 1, 12), None);
        // Dans plus d'une semaine.
        db.playlists.push(SavedPlaylist { start_date: "2026-06-20".into(), ..pl(5, 7) });
        assert_eq!(next(&db, 1, 12), Some((20, 5)));
        // Le mercredi seulement.
        db.playlists.push(SavedPlaylist { days: (0..7).map(|d| d == 2).collect(), ..pl(6, 8) });
        assert_eq!((next(&db, 1, 12), next(&db, 3, 7), next(&db, 3, 8)), (Some((3, 6)), Some((3, 6)), Some((10, 6))));
        // Tous les jours : plus rien aujourd'hui, donc demain matin.
        db.playlists.push(pl(7, 6));
        db.playlists.push(pl(8, 18));
        assert_eq!((next(&db, 1, 12), next(&db, 1, 19)), (Some((1, 8)), Some((2, 7))));
        // Même heure : celle qui a une date passe, comme à l'antenne.
        db.playlists.push(SavedPlaylist { start_date: "2026-06-02".into(), ..pl(9, 6) });
        assert_eq!(next(&db, 1, 19), Some((2, 9)));
    }

    #[test]
    fn prochaine_publicite() {
        let mut db = Database::default();
        db.sequences = vec![
            Sequence { id: 1, spot_ids: vec![7], time: 3600 * 13, enabled: true, days: (0..7).map(|d| d == 4).collect(), ..Default::default() },
            Sequence { id: 2, spot_ids: vec![7], time: 3600 * 14, enabled: true, end_date: "2026-05-01".into(), ..Default::default() },
            Sequence { id: 3, spot_ids: vec![7], time: 3600 * 15, enabled: false, ..Default::default() },
            // Vide.
            Sequence { id: 4, time: 3600 * 16, enabled: true, ..Default::default() },
        ];
        db.spots = vec![crate::model::Spot { id: 7, ..Default::default() }];
        assert_eq!(ad(&db, day(1).and_hms_opt(12, 0, 0).unwrap()).map(|(d, s)| (d.day(), s.id)), Some((5, 1)));
        // Une pub mise dans la plage de 16 h : c'est elle. Retirée : retour à la suivante.
        let next = |db: &Database| ad(db, day(1).and_hms_opt(12, 0, 0).unwrap()).map(|(d, s)| (d.day(), s.id));
        db.sequences[3].spot_ids = vec![7];
        assert_eq!(next(&db), Some((1, 4)));
        db.sequences[3].spot_ids.clear();
        assert_eq!(next(&db), Some((5, 1)));
        db.sequences[0].spot_ids.clear();
        assert_eq!(next(&db), None);
    }

    #[test]
    fn jour_affiche() {
        assert_eq!([1, 2, 3].map(|d| when(day(d), day(1), "20:00")), ["20:00", "demain 20:00", "03-06 20:00"]);
    }
}
