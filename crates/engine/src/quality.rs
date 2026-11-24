//! # QualityController — qualité graphique adaptative (montante ET descendante)
//!
//! Corrige les défauts du premier contrôleur :
//! - la qualité ne remontait jamais (branche « up » inerte) ;
//! - baisse et remontée partageaient le même délai (oscillations) ;
//! - un pic ponctuel (arrivée de tuiles, GC, onglet masqué) dégradait
//!   définitivement ;
//! - seuil de remontée inaccessible sur écran vsync 60 Hz.
//!
//! Principes :
//! - **wanted** = qualité maximale demandée (l'utilisateur / les réglages) ;
//! - **tier**   = qualité effective, qui peut descendre sous `wanted` quand
//!   les mesures le justifient, puis REMONTER progressivement ;
//! - hystérésis forte : délai court pour descendre, long pour remonter,
//!   seuils écartés ;
//! - échantillonnage robuste aux pics : une frame aberrante (tâche de
//!   streaming, reprise d'onglet) n'influence pas l'EMA ;
//! - après une suspension (visibilité), les mesures repartent à zéro.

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

/// Réglages mesurables du contrôleur (tous en ms / s).
struct Tuning {
    /// seuil de baisse : EMA > max(down_abs, ratio × budget frame)
    down_abs_ms: f32,
    /// seuil de remontée : EMA < max(up_abs, ratio × budget frame)
    up_abs_ms: f32,
    down_ratio: f32,
    up_ratio: f32,
    /// délais sustain avant application (asymétriques)
    down_delay_s: f32,
    up_delay_s: f32,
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
        }
    }
}

pub struct QualityController {
    /// qualité effective appliquée au rendu
    pub tier: QualityTier,
    /// qualité maximale souhaitée (mode auto = qui monte jusqu'à wanted)
    pub wanted: QualityTier,
    pub auto: bool,
    /// EMA du temps de frame (ms) — alimentée par les échantillons VALIDES
    ema_ms: f32,
    /// temps passé sous/au-dessus du seuil correspondant (s)
    bad_for: f32,
    good_for: f32,
    /// borne d'échantillon aberrant : une frame > spike_factor × EMA (tâche
    /// de streaming, reprise d'onglet) est ignorée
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
            spike_factor: 4.0,
            tuning: Tuning::default(),
            budget_ms: 1000.0 / 60.0,
        }
    }

    /// Fréquence cible (Hz) — configure le budget de frame pour adapter les
    /// seuils aux écrans 60/120/144 Hz.
    pub fn set_refresh_hz(&mut self, hz: f32) {
        if hz >= 30.0 && hz <= 360.0 {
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
    }

    pub fn update(&mut self, frame_ms: f32, dt: f32) {
        // 1) filtrage des pics : une frame isolée très au-dessus de l'EMA
        //    (ingestion de tuiles, reprise d'onglet) ne doit PAS dégrader
        if self.ema_ms > 0.0 && frame_ms > self.ema_ms * self.spike_factor && frame_ms > 3.0 * self.budget_ms {
            return; // échantillon ignoré
        }
        // borne basse : dt→0 (onglet figé)
        let dt = if dt <= 0.0 { return } else { dt };
        // 2) ema
        let a = 0.06;
        self.ema_ms += (frame_ms - self.ema_ms) * a;

        if !self.auto {
            // mode manuel : tier suit simplement wanted
            self.tier = self.wanted;
            return;
        }

        let down_thr = self.tuning.down_abs_ms.max(self.tuning.down_ratio * self.budget_ms);
        let up_thr = self.tuning.up_abs_ms.max(self.tuning.up_ratio * self.budget_ms);

        if self.ema_ms > down_thr {
            self.bad_for += dt;
            self.good_for = 0.0;
            if self.bad_for >= self.tuning.down_delay_s && self.tier > QualityTier::Low {
                self.tier = QualityTier::from_u8(self.tier as u8 - 1);
                // hystérésis : reset des compteurs, l'EMA garde l'histoire
                self.bad_for = 0.0;
                self.good_for = 0.0;
            }
        } else if self.ema_ms < up_thr {
            self.good_for += dt;
            self.bad_for = 0.0;
            if self.good_for >= self.tuning.up_delay_s && self.tier < self.wanted {
                self.tier = QualityTier::from_u8(self.tier as u8 + 1);
                self.good_for = 0.0;
                self.bad_for = 0.0;
            }
        } else {
            // zone neutre : on consolide le niveau courant
            self.bad_for *= 0.9;
            self.good_for *= 0.9;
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sim(q: &mut QualityController, n: usize, frame_ms: f32) {
        for _ in 0..n {
            q.update(frame_ms, 1.0 / 60.0);
        }
    }

    #[test]
    fn remonte_apres_baisse() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        // charge soutenu → baisse
        sim(&mut q, 120, 55.0); // 2 s à 55 ms
        assert!(q.tier < QualityTier::Ultra, "doit descendre");
        // charge légère → la qualité DOIT remonter (le bug historique)
        sim(&mut q, 300, 3.0); // 5 s à 3 ms
        assert_eq!(q.tier, QualityTier::Ultra, "remontée jusqu'à wanted");
    }

    #[test]
    fn pic_ponctuel_ne_baisse_pas() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        sim(&mut q, 60, 10.0);
        // une frame aberrante (ingestion de tuiles) :
        q.update(800.0, 1.0 / 60.0);
        sim(&mut q, 120, 10.0);
        assert_eq!(q.tier, QualityTier::Ultra, "un pic isolé ne dégrade pas");
    }

    #[test]
    fn hysteresis_ne_oscille_pas() {
        let mut q = QualityController::new(QualityTier::High, true);
        // alternance rapide charge-léger : au plus une action
        for _ in 0..8 {
            sim(&mut q, 20, 35.0); // 0.33 s lourd → pas assez pour baisser
            sim(&mut q, 20, 4.0); // 0.33 s léger
        }
        assert_eq!(q.tier, QualityTier::High, "les délais sustain filtrent l'oscillation");
    }

    #[test]
    fn manuel_niveaux_libres() {
        let mut q = QualityController::new(QualityTier::High, true);
        q.set_tier(QualityTier::Low);
        sim(&mut q, 200, 2.0); // très rapide mais mode manuel
        assert_eq!(q.tier, QualityTier::Low, "le mode manuel ne remonte pas seul");
        q.set_auto(true, QualityTier::High);
        // remontée PROGRESSIVE : Low → Medium → High, ~3 s par étape
        sim(&mut q, 450, 2.0); // 7.5 s
        assert_eq!(q.tier, QualityTier::High, "set_auto reprend la remontée");
    }

    #[test]
    fn reprise_donglet_reset() {
        let mut q = QualityController::new(QualityTier::Ultra, true);
        sim(&mut q, 60, 30.0);
        q.on_resume(); // l'onglet redevient visible
        assert!((q.ema_ms - (1000.0 / 60.0)).abs() < 1e-3, "EMA neutre après reprise");
        sim(&mut q, 60, 3.0);
        assert_eq!(q.tier, QualityTier::Ultra, "pas de décision hâtive après reprise");
    }
}
