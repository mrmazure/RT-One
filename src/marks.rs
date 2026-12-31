//! Sélection multiple dans la liste des playlists : clic, Ctrl+clic, Maj+clic et Ctrl+A.
//! Même fichier dans RT Link (`one/src/marks.rs`).

use std::collections::HashSet;

#[derive(Default, Clone)]
pub struct Marked {
    set: HashSet<u64>,
    /// Ligne d'où part Maj+clic.
    anchor: Option<u64>,
    /// Ligne ouverte dans l'éditeur la dernière fois.
    open: Option<u64>,
}

impl Marked {
    /// À chaque image : rien de caché ne reste sélectionné, et la ligne qu'on ouvre devient la sélection.
    pub fn follow(&mut self, open: Option<u64>, order: &[u64]) {
        if self.open != open {
            (self.open, self.anchor) = (open, open);
            self.set = open.into_iter().collect();
        }
        if !self.set.is_empty() {
            let seen: HashSet<u64> = order.iter().copied().collect();
            self.set.retain(|id| seen.contains(id));
        }
        self.anchor = self.anchor.filter(|a| order.contains(a));
        if self.set.is_empty() {
            self.set.extend(open.filter(|id| order.contains(id)));
            self.anchor = self.anchor.or(open).filter(|a| order.contains(a));
        }
    }

    /// Clic sur une ligne. Rend vrai s'il faut l'ouvrir : un clic simple, sans Ctrl ni Maj.
    pub fn click(&mut self, order: &[u64], id: u64, ctrl: bool, shift: bool) -> bool {
        let at = |x: u64| order.iter().position(|o| *o == x);
        if let Some((a, b)) = self.anchor.filter(|_| shift).and_then(at).zip(at(id)) {
            if !ctrl {
                self.set.clear();
            }
            self.set.extend(&order[a.min(b)..=a.max(b)]);
            return false;
        }
        self.anchor = Some(id);
        if ctrl {
            if !self.set.remove(&id) {
                self.set.insert(id);
            }
        } else {
            self.set = HashSet::from([id]);
        }
        !ctrl && !shift
    }

    pub fn all(&mut self, order: &[u64]) {
        self.set = order.iter().copied().collect();
    }

    pub fn has(&self, id: u64) -> bool {
        self.set.contains(&id)
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    /// Lignes visées par le menu ouvert sur `id` : toute la sélection s'il en fait partie, sinon lui seul.
    pub fn targets(&self, order: &[u64], id: u64) -> Vec<u64> {
        if self.has(id) { order.iter().copied().filter(|o| self.has(*o)).collect() } else { vec![id] }
    }
}

/// Autour de `id` dans la liste affichée : sa place, le nombre de lignes, la précédente et la suivante encore
/// présentes. `None` : pas dans cette liste.
pub fn near(shown: &[u64], id: u64, there: impl Fn(u64) -> bool) -> Option<(usize, usize, Option<u64>, Option<u64>)> {
    let i = shown.iter().position(|x| *x == id)?;
    let ok = |x: &&u64| there(**x);
    Some((i + 1, shown.len(), shown[..i].iter().rev().find(ok).copied(), shown[i + 1..].iter().find(ok).copied()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voisines_dans_la_liste_affichee() {
        let l = [8, 3, 5, 9];
        assert_eq!(near(&l, 3, |_| true), Some((2, 4, Some(8), Some(5))));
        // La 5 a été supprimée entre-temps : on passe par-dessus.
        assert_eq!(near(&l, 3, |x| x != 5), Some((2, 4, Some(8), Some(9))));
        assert_eq!(near(&l, 8, |_| true), Some((1, 4, None, Some(3))));
        assert_eq!(near(&l, 9, |_| true), Some((4, 4, Some(5), None)));
        assert_eq!(near(&l, 7, |_| true), None);
    }

    #[test]
    fn selection_de_plusieurs_playlists() {
        let order = [1, 2, 3, 4, 5];
        let mut m = Marked::default();
        let shown = |m: &Marked| order.into_iter().filter(|i| m.has(*i)).collect::<Vec<_>>();
        // Clic simple : ouvre. Ctrl ajoute à la ligne ouverte, puis retire, sans rien ouvrir.
        assert!(m.click(&order, 2, false, false));
        m.follow(Some(2), &order);
        assert!(!m.click(&order, 4, true, false));
        m.follow(Some(2), &order);
        assert_eq!(shown(&m), [2, 4]);
        assert_eq!((m.targets(&order, 4), m.targets(&order, 5)), (vec![2, 4], vec![5]));
        assert!(!m.click(&order, 2, true, false));
        m.follow(Some(2), &order);
        assert_eq!(shown(&m), [4], "la ligne ouverte peut être retirée");
        // Maj : de la dernière ligne cliquée à celle-ci, dans les deux sens, sans perdre le départ.
        m.click(&order, 4, false, false);
        assert!(!m.click(&order, 5, false, true));
        assert_eq!(shown(&m), [4, 5]);
        m.click(&order, 1, false, true);
        assert_eq!(shown(&m), [1, 2, 3, 4]);
        // Une ligne cachée (recherche, autre onglet, suppression) n'est plus sélectionnée.
        m.follow(Some(2), &[3, 5]);
        assert_eq!(shown(&m), [3]);
        m.follow(Some(2), &[]);
        assert_eq!(m.len(), 0);
        m.follow(Some(2), &order);
        assert_eq!(shown(&m), [2]);
        // Tout, puis une autre playlist ouverte ailleurs prend la place.
        m.all(&order);
        assert_eq!(m.len(), 5);
        m.follow(Some(3), &order);
        assert_eq!(shown(&m), [3]);
        m.follow(None, &order);
        assert_eq!(m.len(), 0);
        // Rien d'ouvert : Ctrl puis Maj marchent quand même.
        m.click(&order, 1, true, false);
        m.click(&order, 2, false, true);
        assert_eq!(shown(&m), [1, 2]);
    }
}
