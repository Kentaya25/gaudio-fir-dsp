//! Filtres biquad (formules du « Audio EQ Cookbook » de R. Bristow-Johnson), calculés en f64.

use std::f64::consts::PI;

/// Coefficients normalisés (a0 = 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

struct Rbj {
    cos: f64,
    alpha: f64,
    a: f64,
}

fn rbj(fs: f64, f0: f64, q: f64, gain_db: f64) -> Rbj {
    let w0 = 2.0 * PI * f0 / fs;
    Rbj { cos: w0.cos(), alpha: w0.sin() / (2.0 * q), a: 10f64.powf(gain_db / 40.0) }
}

impl Coeffs {
    pub const IDENTITY: Coeffs = Coeffs { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Coeffs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    pub fn peaking(fs: f64, f0: f64, gain_db: f64, q: f64) -> Self {
        let Rbj { cos, alpha, a } = rbj(fs, f0, q, gain_db);
        Self::norm(1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a)
    }

    pub fn low_shelf(fs: f64, f0: f64, gain_db: f64, q: f64) -> Self {
        let Rbj { cos, alpha, a } = rbj(fs, f0, q, gain_db);
        let s = 2.0 * a.sqrt() * alpha;
        Self::norm(
            a * ((a + 1.0) - (a - 1.0) * cos + s),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - s),
            (a + 1.0) + (a - 1.0) * cos + s,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - s,
        )
    }

    pub fn high_shelf(fs: f64, f0: f64, gain_db: f64, q: f64) -> Self {
        let Rbj { cos, alpha, a } = rbj(fs, f0, q, gain_db);
        let s = 2.0 * a.sqrt() * alpha;
        Self::norm(
            a * ((a + 1.0) + (a - 1.0) * cos + s),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - s),
            (a + 1.0) - (a - 1.0) * cos + s,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - s,
        )
    }

    pub fn low_pass(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha, .. } = rbj(fs, f0, q, 0.0);
        Self::norm((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn high_pass(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha, .. } = rbj(fs, f0, q, 0.0);
        Self::norm((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    /// Passe-bande, gain de 0 dB au sommet.
    pub fn band_pass(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha, .. } = rbj(fs, f0, q, 0.0);
        Self::norm(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn notch(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha, .. } = rbj(fs, f0, q, 0.0);
        Self::norm(1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn all_pass(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha, .. } = rbj(fs, f0, q, 0.0);
        Self::norm(1.0 - alpha, -2.0 * cos, 1.0 + alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    /// Premier ordre (6 dB/oct), transformation bilinéaire avec pré-distorsion.
    fn first_order(fs: f64, f0: f64, num: (f64, f64), den: (f64, f64)) -> Self {
        // H(s) = (n1·s + n0) / (d1·s + d0), pulsation de coupure normalisée à 1.
        let k = (PI * f0 / fs).tan();
        let (n1, n0) = num;
        let (d1, d0) = den;
        Self::norm(n1 + n0 * k, n0 * k - n1, 0.0, d1 + d0 * k, d0 * k - d1, 0.0)
    }

    pub fn low_pass1(fs: f64, f0: f64) -> Self {
        Self::first_order(fs, f0, (0.0, 1.0), (1.0, 1.0))
    }

    pub fn high_pass1(fs: f64, f0: f64) -> Self {
        Self::first_order(fs, f0, (1.0, 0.0), (1.0, 1.0))
    }

    /// Étagère grave du 1er ordre : gain `gain_db` en continu, moitié du gain (en dB) à `f0`.
    pub fn low_shelf1(fs: f64, f0: f64, gain_db: f64) -> Self {
        let r = 10f64.powf(gain_db / 40.0); // √G
        Self::first_order(fs, f0, (1.0, r), (1.0, 1.0 / r))
    }

    /// Étagère aiguë du 1er ordre : gain `gain_db` à Nyquist, moitié du gain (en dB) à `f0`.
    pub fn high_shelf1(fs: f64, f0: f64, gain_db: f64) -> Self {
        let g = 10f64.powf(gain_db / 20.0);
        let r = g.sqrt();
        Self::first_order(fs, f0, (g, r), (1.0, r))
    }

    /// Module de la réponse en fréquence, en dB.
    pub fn magnitude_db(&self, fs: f64, f: f64) -> f64 {
        let w = 2.0 * PI * f / fs;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
    }

    /// Phase de la réponse en fréquence, en radians (entre −π et π).
    pub fn phase_rad(&self, fs: f64, f: f64) -> f64 {
        let w = 2.0 * PI * f / fs;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        ni.atan2(nr) - di.atan2(dr)
    }
}

/// Biquad en forme directe II transposée, état en f64 (stable même à très basse fréquence).
#[derive(Debug, Clone)]
pub struct Biquad {
    c: Coeffs,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub fn new(c: Coeffs) -> Self {
        Biquad { c, z1: 0.0, z2: 0.0 }
    }

    #[inline]
    pub fn tick(&mut self, x: f64) -> f64 {
        let c = &self.c;
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            *s = self.tick(*s as f64) as f32;
        }
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FS: f64 = 48_000.0;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() < tol
    }

    #[test]
    fn peaking_hits_gain_at_center() {
        for (g, q) in [(-6.0, 4.0), (3.5, 0.7), (-12.0, 10.0)] {
            let c = Coeffs::peaking(FS, 1000.0, g, q);
            assert!(close(c.magnitude_db(FS, 1000.0), g, 1e-6));
            assert!(close(c.magnitude_db(FS, 20.0), 0.0, 0.05));
        }
    }

    #[test]
    fn shelves_have_half_gain_at_corner() {
        let ls = Coeffs::low_shelf(FS, 200.0, 6.0, std::f64::consts::FRAC_1_SQRT_2);
        assert!(close(ls.magnitude_db(FS, 1.0), 6.0, 0.01));
        assert!(close(ls.magnitude_db(FS, 200.0), 3.0, 1e-6));
        let hs = Coeffs::high_shelf(FS, 5000.0, -4.0, std::f64::consts::FRAC_1_SQRT_2);
        assert!(close(hs.magnitude_db(FS, 23_999.0), -4.0, 0.01));
        assert!(close(hs.magnitude_db(FS, 5000.0), -2.0, 1e-6));
        let ls1 = Coeffs::low_shelf1(FS, 300.0, 8.0);
        assert!(close(ls1.magnitude_db(FS, 0.1), 8.0, 0.01));
        assert!(close(ls1.magnitude_db(FS, 300.0), 4.0, 1e-6));
        let hs1 = Coeffs::high_shelf1(FS, 3000.0, -6.0);
        assert!(close(hs1.magnitude_db(FS, 0.1), 0.0, 0.01));
        assert!(close(hs1.magnitude_db(FS, 3000.0), -3.0, 1e-6));
    }

    #[test]
    fn pass_filters_are_minus_3db_at_cutoff() {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        for c in [
            Coeffs::low_pass(FS, 80.0, q),
            Coeffs::high_pass(FS, 80.0, q),
            Coeffs::low_pass1(FS, 80.0),
            Coeffs::high_pass1(FS, 80.0),
        ] {
            assert!(close(c.magnitude_db(FS, 80.0), -3.0103, 1e-3));
        }
    }

    #[test]
    fn time_domain_matches_magnitude() {
        // Sinus de 1 kHz à travers un PK -6 dB : l'amplitude en régime établi doit valoir -6 dB.
        let mut bq = Biquad::new(Coeffs::peaking(FS, 1000.0, -6.0, 2.0));
        let mut buf: Vec<f32> = (0..48_000).map(|n| (2.0 * PI * 1000.0 * n as f64 / FS).sin() as f32).collect();
        bq.process(&mut buf);
        let peak = buf[24_000..].iter().fold(0f32, |m, &v| m.max(v.abs())) as f64;
        assert!(close(20.0 * peak.log10(), -6.0, 0.01));
    }
}
