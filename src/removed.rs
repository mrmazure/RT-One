//! Objets retirés de la file d'antenne, à remettre près de leurs voisins même si la file a avancé entre-temps.

use crate::app::App;
use crate::model::PlaylistItem;

/// Retraits que l'on peut annuler, du plus ancien au plus récent.
const KEPT: usize = 30;

pub struct Removed {
    pub items: Vec<PlaylistItem>,
    /// Numéros de toute la file juste avant le retrait.
    order: Vec<u64>,
}

impl Removed {
    /// Chacun derrière son voisin d'avant s'il est encore là, sinon devant celui d'après. Sans voisin : en tête.
    pub fn put_back(self, queue: &mut Vec<PlaylistItem>) {
        let mut items = self.items;
        items.sort_by_key(|i| self.order.iter().position(|u| *u == i.uid));
        for it in items {
            let at = self.order.iter().position(|u| *u == it.uid).unwrap_or(self.order.len());
            let find = |u: &u64| queue.iter().position(|x| x.uid == *u);
            let before = self.order[..at].iter().rev().find_map(find).map(|i| i + 1);
            let after = || self.order.iter().skip(at + 1).find_map(find);
            let to = before.or_else(after).unwrap_or(0);
            queue.insert(to, it);
        }
    }
}

impl App {
    /// Ordre de la file, à prendre avant un retrait.
    pub fn queue_order(&self) -> Vec<u64> {
        self.db.queue.iter().map(|i| i.uid).collect()
    }

    pub fn note_removed(&mut self, order: Vec<u64>, items: Vec<PlaylistItem>) {
        if items.is_empty() {
            return;
        }
        let all = &mut self.w.removed;
        all.push(Removed { items, order });
        all.drain(..all.len().saturating_sub(KEPT));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(l: &str) -> Vec<PlaylistItem> {
        l.chars().map(|c| PlaylistItem { uid: c as u64, title: c.into(), ..Default::default() }).collect()
    }
    fn names(q: &[PlaylistItem]) -> String {
        q.iter().map(|i| i.title.as_str()).collect()
    }
    /// Retire `out` de ABCDEF, laisse la file devenir `now`, puis remet.
    fn back(out: &str, now: &str) -> String {
        let r = Removed { items: queue(out), order: queue("ABCDEF").iter().map(|i| i.uid).collect() };
        let mut q = queue(now);
        r.put_back(&mut q);
        names(&q)
    }

    #[test]
    fn retour_pres_des_voisins() {
        assert_eq!(back("E", "ABCDF"), "ABCDEF");
        // La file a avancé.
        assert_eq!(back("E", "CDF"), "CDEF");
        assert_eq!(back("E", "F"), "EF");
        assert_eq!(back("B", "DEF"), "BDEF");
        // Tous ses voisins sont passés : en tête, devant ce qui est arrivé depuis.
        assert_eq!(back("F", "XY"), "FXY");
        assert_eq!(back("ABCDEF", ""), "ABCDEF");
        assert_eq!(back("BCD", "AEXF"), "ABCDEXF");
        assert_eq!(back("DB", "ACEF"), "ABCDEF");
    }
}
