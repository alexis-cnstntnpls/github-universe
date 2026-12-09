//! # QualityController — qualité graphique adaptative (montante ET descendante)
//!
//! Corrige les défauts des contrôleurs précédents :
//! - la qualité ne remontait jamais (branche « up » inerte) ;
//! - la mesure confondait « vsync-pacé » et « lent » : `max(cpu_ms, dt)` est
//!   TOUJOURS ≥ 16,67 ms sur un écran 60 Hz → le seuil de remontée (8 ms)
//!   était mathématiquement inatteignable en production ;
//! - le filtre de pics ignorait une tempête SOUTENUE indéfiniment (les frames
//!   très lentes rataient toutes le filtre → aucune dégradation) ;
//! - un pic ponctuel (arrivée de tuiles, GC) dégradait définitivement.
//!
//! ## Mesure de charge (indépendante du vsync)
//! `work_ms` = temps CPU de la frame (elapsed), PAS borné par dt. Le vsync
//! (dt ≈ budget) n'a jamais dit que la scène était lourde. Le manqué de
//! vsync, lui, est un signal GPU-bound réel : seul un dt NETTEMENT au-dessus
//! du budget (> 1.35×) est intégré à la charge.
//!
//! ## Remontée à deux étages
//! 1. **Marge prouvée** : EMA de charge < up_thr soutenu 3 s → +1 niveau.
//!    Fonctionne sur écran vsync (charge 2–4 ms < 8 ms).
//! 2. **Sonde** (cas GPU-bound où la charge CPU paraît saine) : après une
//!    longue stabilité en zone neutre, essai d'un niveau au-dessus ;
//!    rollback si la charge se dégrade, avec délai de carence avant nouvelle
//!    sonde. Sans timestamp queries GPU c'est le seul mécanisme honnête.
//!
//! Principes : **wanted** = max demandé ; **tier** = effectif (peut remonter) ;
//! hystérésis : descente rapide (1,2 s), remontée lente (3 s) ; pics isolés
//! filtrés une quarantaine BORNÉE (0,5 s) puis acceptés ; après suspension,
//! mesures neutres.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum QualityTier {
    Low = 0,
    Medium = 1,
    High = 2,
    Ultra = 3,
}

impl QualityTier {
    pub fn render_scale(self) -> f32 {
        match self {
            QualityTier::Low => 0.70,
            QualityTier::Medium => 0.85,
            QualityTier::High => 1.0,
            QualityTier::Ultra => 1.0,
        }
    }
    pub fn bloom(self) -> bool {
        !matches!(self, QualityTier::Low)
    }
    pub fn density(self) -> f32 {
        match self {
            QualityTier::Low => 0.5,
            QualityTier::Medium => 0.8,
            QualityTier::High | QualityTier::Ultra => 1.0,
        }
    }
    pub fn max_instances(self) -> usize {
        match self {
            QualityTier::Low => 60_000,
            QualityTier::Medium => 120_000,
            QualityTier::High => 250_000,
            QualityTier::Ultra => 500_000,
        }
    }
}

impl QualityTier {
    fn from_u8(v: u8) -> QualityTier {
        match v {
            0 => QualityTier::Low,
            1 => QualityTier::Medium,
            2 => QualityTier::High,
            _ => QualityTier::Ultra,
        }
    }
}

/// Réglages mesurables du contrôleur (ms / s).
struct Tuning {
    down_abs_ms: f32,
    up_abs_ms: f32,
    down_ratio: f32,
    up_ratio: f32,
    down_delay_s: f32,
    up_delay_s: f32,
    /// quarantaine de pics maximale : au-delà, les frames lentes sont
    /// acceptées (une tempête soutenue doit dégrader)
    quarantine_max_s: f32,
    /// seuil d'un « vsync manqué » : dt > missed_ratio × budget = charge réelle
    missed_ratio: f32,
    /// sonde : stabilité neutre nécessaire avant essai, fenêtre de grâce,
    /// carence après rollback
    probe_stable_s: f32,
    probe_grace_s: f32,
    probe_blackout_s: f32,
}
impl Default for Tuning {
    fn default() -> Self {
        Self {
            // baisser : lourd et soutenu ; remonter : nette marge, longtemps
            down_abs_ms: 26.0,
            up_abs_ms: 8.0,
            down_ratio: 1.45,
            up_ratio: 0.48,
            down_delay_s: 1.2,
            up_delay_s: 3.0,
            quarantine_max_s: 0.5,
            missed_ratio: 1.35,
            probe_stable_s: 6.0,
            probe_grace_s: 1.5,
            probe_blackout_s: 15.0,
        }
    }
}

/// Sonde de remontée expérimentale en cours.
#[derive(Debug, Clone, Copy)]
struct Probe {
    /// niveau AVANT la sonde (rollback)
    from: QualityTier,
    /// temps de grâce restant (s)
    grace_s: f32,
}

pub struct QualityController {
    /// qualité effective appliquée au rendu
    pub tier: QualityTier,
    /// qualité maximale souhaitée (mode auto = qui monte jusqu'à wanted)
    pub wanted: QualityTier,
    pub auto: bool,
    /// EMA de la CHARGE (ms) — travail CPU/vsync-manqué, pas le pas vsync
    ema_ms: f32,
    bad_for: f32,
    good_for: f32,
    /// quarantaine de pics : temps cumulé de frames ignorées
    quarantine_s: f32,
    /// stabilité en zone neutre (s) — déclenche les sondes
    neutral_for: f32,
    /// carence de sonde (s restantes) — après rollback ou sonde refusée
    probe_blackout_s: f32,
    probe: Option<Probe>,
    spike_factor: f32,
    tuning: Tuning,
    /// budget frame nominal (1000 / hz) — 60 Hz par défaut
    budget_ms: f32,
}

impl QualityController {
    pub fn new(tier: QualityTier, auto: bool) -> Self {
        Self {
            tier,
            wanted: tier,
            auto,
            ema_ms: 16.7,
            bad_for: 0.0,
            good_for: 0.0,
            quarantine_s: 0.0,
            neutral_for: 0.0,
            probe_blackout_s: 0.0,
            probe: None,
            spike_factor: 4.0,
            tuning: Tuning::default(),
            budget_ms: 1000.0 / 60.0,
        }
    }

    /// Fréquence cible (Hz) — budget de frame pour adapter les seuils
    /// aux écrans 60/120/144 Hz.
    pub fn set_refresh_hz(&mut self, hz: f32) {
        if (30.0..=360.0).contains(&hz) {
            self.budget_ms = 1000.0 / hz;
        }
    }

    /// À appeler après une suspension (onglet masqué, perte de focus) :
    /// les mesures redeviennent neutres et aucun changement n'est décidé
    /// avant d'avoir re-mesuré.
    pub fn on_resume(&mut self) {
        self.ema_ms = self.budget_ms;
        self.bad_for = 0.0;
        self.good_for = 0.0;
        self.quarantine_s = 0.0;
        self.neutral_for = 0.0;
        self.probe = None;
        self.probe_blackout_s = 0.0;
    }

    /// Mise à jour par frame.
    ///
    /// * `work_ms` — temps CPU de la frame (elapsed), PAS maxé avec dt :
    ///   le vsync n'est pas de la charge. C'est la mesure indépendante de
    ///   la fréquence d'affichage.
    /// * `dt` — delta mur réel : seul un vsync MANQUÉ nettement
    ///   (`dt > missed_ratio × budget`) signale une surcharge GPU-bound
    ///   invisible côté CPU et est intégré.
    pub fn update(&mut self, work_ms: f32, dt: f32) {
        if work_ms <= 0.0 || !work_ms.is_finite() {
            return;
        }
        if dt <= 0.0 {
            return;
        }
        // charge effective : travail CPU, complété par un vsync manqué
        // (GPU-bound). dt ≈ budget (vsync respecté) ne compte PAS.
        // NB : dt en secondes, budget en ms — comparaison homogène.
        let mut load_ms = work_ms;
        if dt * 1000.0 > self.tuning.missed_ratio * self.budget_ms {
            load_ms = load_ms.max(dt * 1000.0);
        }

        // filtre des pics avec quarantaine BORNÉE : une frame aberrante
        // (ingestion de tuiles, GC) est ignorée, mais une tempête SOUTENUE
        // finit par être acceptée — jamais d'ignorance indéfinie.
        let is_spike = self.ema_ms > 0.0
            && load_ms > self.ema_ms * self.spike_factor
            && load_ms > 3.0 * self.budget_ms
            && load_ms > self.tuning.down_abs_ms;
        if is_spike && self.quarantine_s < self.tuning.quarantine_max_s {
            self.quarantine_s += dt;
            return; // échantillon ignoré
        }

        // 2) EMA de charge (α=0.06 ≈ empire ~10 frames)
        let a = 0.06;
        self.ema_ms += (load_ms - self.ema_ms) * a;

        if !self.auto {
            // mode manuel : tier suit simplement wanted
            self.tier = self.wanted;
            return;
        }

        let down_thr = self
            .tuning
            .down_abs_ms
            .max(self.tuning.down_ratio * self.budget_ms);
        let up_thr = self
            .tuning
            .up_abs_ms
            .max(self.tuning.up_ratio * self.budget_ms);

        // sonde en cours : grâce/rollback
        if let Some(p) = &mut self.probe {
            p.grace_s -= dt;
            if self.ema_ms > down_thr {
                // la sonde a dégradé : rollback + carence
                self.tier = p.from;
                self.probe = None;
                self.probe_blackout_s = self.tuning.probe_blackout_s;
                self.bad_for = 0.0;
                self.good_for = 0.0;
                self.neutral_for = 0.0;
                return;
            }
            if p.grace_s <= 0.0 {
                // sonde ACCEPTÉE : la charge reste saine sur le niveau supérieur
                self.probe = None;
                self.good_for = 0.0;
                self.bad_for = 0.0;
                self.neutral_for = 0.0;
                self.probe_blackout_s = 0.0;
                return;
            }
            // pendant la grâce : pas d'autre décision
            return;
        }

        if self.ema_ms > down_thr {
            self.bad_for += dt;
            self.good_for = 0.0;
            self.neutral_for = 0.0;
            self.probe_blackout_s = (self.probe_blackout_s - dt).max(0.0);
            if self.bad_for >= self.tuning.down_delay_s && self.tier > QualityTier::Low {
                self.tier = QualityTier::from_u8(self.tier as u8 - 1);
                // hystérésis : reset des compteurs, l'EMA garde l'histoire
                self.bad_for = 0.0;
                self.good_for = 0.0;
                self.neutral_for = 0.0;
            }
        } else if self.ema_ms < up_thr {
            self.good_for += dt;
            self.bad_for = 0.0;
            self.neutral_for = 0.0;
            if self.good_for >= self.tuning.up_delay_s && self.tier < self.wanted {
                self.tier = QualityTier::from_u8(self.tier as u8 + 1);
                self.good_for = 0.0;
                self.bad_for = 0.0;
            }
        } else {
            // zone neutre (charge modérée ou vsync-pacé) : on consolide,
            // et on tente une SONDE de remontée après vraie stabilité —
            // le seul chemin honnête quand la charge CPU paraît saine
            // mais ne prouve pas une pleine marge.
            self.bad_for *= 0.9;
            self.good_for *= 0.9;
            self.probe_blackout_s = (self.probe_blackout_s - dt).max(0.0);
            self.neutral_for += dt;
            if self.neutral_for >= self.tuning.probe_stable_s
                && self.probe_blackout_s <= 0.0
                && self.tier < self.wanted
            {
                let from = self.tier;
                self.tier = QualityTier::from_u8(from as u8 + 1);
                self.probe = Some(Probe {
                    from,
                    grace_s: self.tuning.probe_grace_s,
                });
                self.neutral_for = 0.0;
            }
        }
    }

    /// Sélection manuelle (les réglages) — désactive le mode automatique.
    pub fn set_tier(&mut self, t: QualityTier) {
        self.wanted = t;
        self.tier = t;
        self.auto = false;
    }

    /// Mode automatique réel : redescend jusqu'à `wanted` progressivement.
    pub fn set_auto(&mut self, on: bool, cap: QualityTier) {
        self.auto = on;
        if on {
            self.wanted = cap;
            self.good_for = 0.0;
            self.bad_for = 0.0;
            self.neutral_for = 0.0;
            self.probe = None;
            self.probe_blackout_s = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sim(q: &mut QualityController, n: usize, work_ms: f32, dt_ms: f32) {
        for _ in 0..n {
            q.update(work_ms, dt_ms / 1000.0);
        }
    }

    #[test]
    fn remonte_apres_baisse() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        // charge soutenu → baisse
        sim(&mut q, 120, 55.0, 16.7); // 2 s à 55 ms de travail
        assert!(q.tier < QualityTier::Ultra, "doit descendre");
        // charge légère → la qualité DOIT remonter (le bug historique)
        sim(&mut q, 300, 3.0, 16.7); // 5 s à 3 ms
        assert_eq!(q.tier, QualityTier::Ultra, "remontée jusqu'à wanted");
    }

    // LE test de l'audit : écran vsync 60 Hz — dt = 16,67 ms PILE entre les
    // frames (le pas vsync n'est pas une charge), charge CPU légère.
    // Avant correctif : la mesure était max(work, dt·1000) = 16,67 → EMA
    // collée au budget → remontée impossible. Maintenant : work seul (3 ms)
    // < seuil → remontée.
    #[test]
    fn remonte_sur_ecran_vsync_60hz() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        q.set_refresh_hz(60.0);
        // 3 s de charge lourde (work 34 ms, dt vsync normal)
        sim(&mut q, 180, 34.0, 16.7);
        assert!(q.tier < QualityTier::Ultra, "doit descendre sous charge");
        let dropped = q.tier;
        // 8 s : dt = 16,67 ms (vsync respecté), travail réel 3 ms
        sim(&mut q, 480, 3.0, 16.67);
        assert!(
            q.tier > dropped,
            "sur un écran vsync 60 Hz la qualité DOIT remonter (work 3 ms < up_thr)"
        );
    }

    // GPU-bound : le CPU paraît sain mais dt montre des vsync manqués →
    // la charge intègre le dt et la qualité descend.
    #[test]
    fn gpu_bound_via_vsync_manque() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        q.set_refresh_hz(60.0);
        // work CPU 5 ms mais dt 40 ms (2 vsync manqués chaque frame)
        sim(&mut q, 240, 5.0, 40.0);
        assert!(
            q.tier < QualityTier::Ultra,
            "vsync manqué soutenu = surcharge réelle"
        );
    }

    // Tempête soutenue de frames très lentes : la quarantaine est BORNÉE,
    // la qualité doit finir par descendre (avant : ignoré indéfiniment).
    #[test]
    fn tempete_soutenue_finit_par_descendre() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        q.set_refresh_hz(60.0);
        // 3 s : chaque frame à 300 ms (storm de streaming)
        // 60 frames de 16.7 ms ≈ 1 s ; ici dt réel = 300 ms → 10 frames ≈ 3 s
        sim(&mut q, 12, 300.0, 300.0);
        assert!(
            q.tier < QualityTier::Ultra,
            "une tempête soutenue doit dégrader"
        );
    }

    // Sonde de remontée : charge CPU modérée (10 ms, vsync-pacé) qui ne
    // prouve PAS une pleine marge — après stabilité, un niveau d'essai puis
    // rollback si la charge se dégrade.
    #[test]
    fn sonde_remonte_en_zone_neutre_puis_rollback() {
        let mut q = QualityController::new(QualityTier::Medium, true);
        q.set_auto(true, QualityTier::Ultra);
        q.set_refresh_hz(60.0);
        // zone neutre : work 10 ms (entre up_thr 8 et down_thr 26), vsync ok
        // 6 s de stabilité → sonde Medium → High
        sim(&mut q, 400, 10.0, 16.7);
        assert!(q.tier > QualityTier::Medium, "sonde après stabilité neutre");
        // la charge se dégrade franchement juste après → rollback au niveau d'avant
        sim(&mut q, 60, 40.0, 16.7);
        assert_eq!(
            q.tier,
            QualityTier::Medium,
            "rollback de la sonde quand la charge se dégrade"
        );
    }

    #[test]
    fn pic_ponctuel_ne_baisse_pas() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        sim(&mut q, 60, 10.0, 16.7);
        // une frame aberrante (ingestion de tuiles) :
        q.update(800.0, 1.0 / 60.0);
        sim(&mut q, 120, 10.0, 16.7);
        assert_eq!(q.tier, QualityTier::Ultra, "un pic isolé ne dégrade pas");
    }

    #[test]
    fn hysteresis_ne_oscille_pas() {
        let mut q = QualityController::new(QualityTier::High, true);
        // alternance rapide charge-léger : au plus une action
        for _ in 0..8 {
            sim(&mut q, 20, 35.0, 16.7); // 0,33 s lourd → pas assez pour baisser
            sim(&mut q, 20, 4.0, 16.7); // 0,33 s léger
        }
        assert_eq!(
            q.tier,
            QualityTier::High,
            "les délais sustain filtrent l'oscillation"
        );
    }

    #[test]
    fn manuel_niveaux_libres() {
        let mut q = QualityController::new(QualityTier::High, true);
        q.set_tier(QualityTier::Low);
        sim(&mut q, 200, 2.0, 16.7); // très rapide mais mode manuel
        assert_eq!(
            q.tier,
            QualityTier::Low,
            "le mode manuel ne remonte pas seul"
        );
        q.set_auto(true, QualityTier::High);
        // remontée PROGRESSIVE : Low → Medium → High, ~3 s par étape
        sim(&mut q, 450, 2.0, 16.7); // 7,5 s
        assert_eq!(q.tier, QualityTier::High, "set_auto reprend la remontée");
    }

    #[test]
    fn reprise_donglet_reset() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        sim(&mut q, 60, 30.0, 16.7);
        q.on_resume(); // l'onglet redevient visible
        assert!(
            (q.ema_ms - (1000.0 / 60.0)).abs() < 1e-3,
            "EMA neutre après reprise"
        );
        sim(&mut q, 60, 3.0, 16.7);
        assert_eq!(
            q.tier,
            QualityTier::Ultra,
            "pas de décision hâtive après reprise"
        );
    }
}
