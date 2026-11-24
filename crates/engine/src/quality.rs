//! # QualityController — qualité graphique adaptative
//!
//! Surveille le temps de frame (EMA) et ajuste le niveau de qualité avec
//! hystérésis pour éviter les oscillations : échelle de rendu, bloom,
//! densité du champ d'étoiles, budget d'instances.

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
            QualityTier::Low => 0.55,
            QualityTier::Medium => 0.75,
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

pub struct QualityController {
    pub tier: QualityTier,
    pub auto: bool,
    /// EMA du temps de frame (ms)
    ema_ms: f32,
    /// temps depuis le dernier changement de tier (s)
    since_change: f32,
}

impl QualityController {
    pub fn new(tier: QualityTier, auto: bool) -> Self {
        Self { tier, auto, ema_ms: 16.7, since_change: 0.0 }
    }

    pub fn update(&mut self, frame_ms: f32, dt: f32) {
        let a = 0.05;
        self.ema_ms += (frame_ms - self.ema_ms) * a;
        self.since_change += dt;
        if !self.auto || self.since_change < 1.5 {
            return;
        }
        // seuils avec hystérésis : dégrade au-dessus de 22ms, remonte sous 15ms
        let new = if self.ema_ms > 22.0 && self.tier > QualityTier::Low {
            self.since_change = 0.0;
            QualityTier::from_u8(self.tier as u8 - 1)
        } else if self.ema_ms < 15.0 && self.tier < QualityTier::Ultra {
            // ne remonte que si on est sur High ou plus demandé ; on reste sur le tier demandé
            self.tier // on ne remonte pas automatiquement au-delà du tier initial
        } else {
            self.tier
        };
        self.tier = new;
    }

    pub fn set_tier(&mut self, t: QualityTier) {
        self.tier = t;
        self.auto = false;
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
