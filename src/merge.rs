//! Une fiche ouverte à deux endroits (studio et RT Link) : chacun ne change que ce qu'il a vraiment modifié.

use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

/// Égaux à un arrondi près : un nombre qui a voyagé en texte peut perdre sa dernière décimale.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-4,
            _ => x == y,
        },
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w))),
        _ => a == b,
    }
}

/// `new` a été faite à partir de `old`, pendant que la fiche devenait `cur`. Rend `cur` avec les seuls champs changés
/// dans `new`, et les champs changés des deux côtés : là, `new` l'emporte.
pub fn merge<T: Serialize + DeserializeOwned + Clone>(old: &T, new: &T, cur: &T) -> (T, Vec<String>) {
    let (Ok(Value::Object(o)), Ok(Value::Object(n)), Ok(Value::Object(mut c))) = (serde_json::to_value(old), serde_json::to_value(new), serde_json::to_value(cur)) else {
        return (new.clone(), vec![]);
    };
    let mut both = vec![];
    for (k, v) in n {
        let was = o.get(&k).unwrap_or(&Value::Null);
        if same(&v, was) {
            continue;
        }
        let now = c.get(&k).unwrap_or(&Value::Null);
        if !same(now, was) && !same(now, &v) {
            both.push(k.clone());
        }
        c.insert(k, v);
    }
    match serde_json::from_value(Value::Object(c)) {
        Ok(t) => (t, both),
        Err(_) => (new.clone(), both),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Song;

    #[test]
    fn deux_fiches_ouvertes_ensemble() {
        let old = Song { id: 1, title: "A".into(), rating: 5, year: 1999, duration: 200.123456789, ..Default::default() };
        // RT Link a changé le titre et l'année, le studio l'appréciation et l'année.
        let new = Song { title: "B".into(), year: 2001, ..old.clone() };
        let cur = Song { rating: 9, year: 2000, plays: 4, ..old.clone() };
        let (s, both) = merge(&old, &new, &cur);
        assert_eq!((s.title.as_str(), s.rating, s.year, s.plays), ("B", 9, 2001, 4));
        assert_eq!(both, ["year"]);
        assert!(merge(&old, &old, &cur).0 == cur, "rien de changé : rien d'effacé");
    }
}
