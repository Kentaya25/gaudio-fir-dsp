//! Convolution partitionnée uniforme (overlap-save + ligne à retard fréquentielle).
//!
//! Le filtre est découpé en partitions de `B` échantillons, transformées une fois pour toutes.
//! À chaque bloc de `B` échantillons : une FFT de 2B points, une multiplication-accumulation par partition,
//! une FFT inverse. Coût par échantillon ≈ indépendant de la longueur du bloc pour la partie FFT,
//! proportionnel à la longueur du filtre / B pour l'accumulation.
//!
//! **Temps réel** : `process_block` et `StreamConvolver::process` n'allouent pas, ne verrouillent pas
//! et ne font aucune entrée/sortie.
//!
//! Étape suivante prévue : partitions non uniformes (petites en tête, grandes sur un thread de travail)
//! pour les très longs filtres avec un tout petit tampon ASIO.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

pub struct PartitionedConvolver {
    block: usize,
    parts: usize,
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    /// Spectres des partitions du filtre, `parts × (block + 1)`, déjà mis à l'échelle 1/(2B).
    ir_spectra: Vec<Complex32>,
    /// Spectres des derniers blocs d'entrée (anneau), `parts × (block + 1)`.
    fdl: Vec<Complex32>,
    fdl_pos: usize,
    /// Fenêtre d'entrée : bloc précédent + bloc courant.
    window: Vec<f32>,
    time: Vec<f32>,
    acc: Vec<Complex32>,
    scratch_fwd: Vec<Complex32>,
    scratch_inv: Vec<Complex32>,
}

impl PartitionedConvolver {
    pub fn new(ir: &[f32], block: usize) -> Self {
        assert!(block > 0, "taille de bloc nulle");
        let n = 2 * block;
        let bins = block + 1;
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(n);
        let c2r = planner.plan_fft_inverse(n);
        let parts = ir.len().div_ceil(block).max(1);

        let mut ir_spectra = vec![Complex32::default(); parts * bins];
        let mut time = vec![0.0f32; n];
        let mut scratch_fwd = r2c.make_scratch_vec();
        let scale = 1.0 / n as f32;
        for p in 0..parts {
            time.fill(0.0);
            let start = (p * block).min(ir.len());
            let end = (start + block).min(ir.len());
            for (d, &h) in time.iter_mut().zip(&ir[start..end]) {
                *d = h * scale;
            }
            r2c.process_with_scratch(&mut time, &mut ir_spectra[p * bins..(p + 1) * bins], &mut scratch_fwd)
                .expect("tailles FFT cohérentes");
        }

        PartitionedConvolver {
            block,
            parts,
            scratch_inv: c2r.make_scratch_vec(),
            r2c,
            c2r,
            ir_spectra,
            fdl: vec![Complex32::default(); parts * bins],
            fdl_pos: 0,
            window: vec![0.0; n],
            time,
            acc: vec![Complex32::default(); bins],
            scratch_fwd,
        }
    }

    pub fn block_size(&self) -> usize {
        self.block
    }

    /// Traite exactement `block_size()` échantillons, sans latence ajoutée.
    pub fn process_block(&mut self, input: &[f32], output: &mut [f32]) {
        let b = self.block;
        let bins = b + 1;
        assert!(input.len() == b && output.len() == b, "bloc de taille incorrecte");

        self.window.copy_within(b.., 0);
        self.window[b..].copy_from_slice(input);
        self.time.copy_from_slice(&self.window);

        self.fdl_pos = (self.fdl_pos + 1) % self.parts;
        let pos = self.fdl_pos;
        // Les FFT ne peuvent échouer qu'en cas de tailles incohérentes, garanties à la construction.
        let _ = self.r2c.process_with_scratch(
            &mut self.time,
            &mut self.fdl[pos * bins..(pos + 1) * bins],
            &mut self.scratch_fwd,
        );

        self.acc.fill(Complex32::default());
        for p in 0..self.parts {
            let idx = (pos + self.parts - p) % self.parts;
            let x = &self.fdl[idx * bins..(idx + 1) * bins];
            let h = &self.ir_spectra[p * bins..(p + 1) * bins];
            for ((a, &xv), &hv) in self.acc.iter_mut().zip(x).zip(h) {
                *a += xv * hv;
            }
        }
        // Composantes continue et de Nyquist : réelles par construction, on élimine le bruit d'arrondi.
        self.acc[0].im = 0.0;
        self.acc[b].im = 0.0;
        let _ = self.c2r.process_with_scratch(&mut self.acc, &mut self.time, &mut self.scratch_inv);
        output.copy_from_slice(&self.time[b..]);
    }

    pub fn reset(&mut self) {
        self.fdl.fill(Complex32::default());
        self.window.fill(0.0);
        self.fdl_pos = 0;
    }
}

/// Accepte des tampons de n'importe quelle taille, au prix d'une latence de `block` échantillons.
/// Si l'hôte fournit toujours des tampons de `block` échantillons, utiliser directement
/// [`PartitionedConvolver::process_block`] (latence nulle).
pub struct StreamConvolver {
    conv: PartitionedConvolver,
    in_block: Vec<f32>,
    out_block: Vec<f32>,
    fill: usize,
}

impl StreamConvolver {
    pub fn new(ir: &[f32], block: usize) -> Self {
        StreamConvolver {
            conv: PartitionedConvolver::new(ir, block),
            in_block: vec![0.0; block],
            out_block: vec![0.0; block],
            fill: 0,
        }
    }

    pub fn latency(&self) -> usize {
        self.conv.block_size()
    }

    /// Traitement sur place.
    pub fn process(&mut self, buf: &mut [f32]) {
        let b = self.conv.block_size();
        for s in buf {
            let x = *s;
            *s = self.out_block[self.fill];
            self.in_block[self.fill] = x;
            self.fill += 1;
            if self.fill == b {
                self.conv.process_block(&self.in_block, &mut self.out_block);
                self.fill = 0;
            }
        }
    }

    pub fn reset(&mut self) {
        self.conv.reset();
        self.in_block.fill(0.0);
        self.out_block.fill(0.0);
        self.fill = 0;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Générateur pseudo-aléatoire déterministe (pas de dépendance pour les tests).
    pub struct Lcg(pub u64);
    impl Lcg {
        pub fn next_f32(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        }
        pub fn next_usize(&mut self, max: usize) -> usize {
            ((self.next_f32() * 0.5 + 0.5) * max as f32) as usize % max.max(1)
        }
    }

    fn direct(x: &[f32], h: &[f32]) -> Vec<f64> {
        let mut y = vec![0.0f64; x.len() + h.len() - 1];
        for (i, &xv) in x.iter().enumerate() {
            for (j, &hv) in h.iter().enumerate() {
                y[i + j] += xv as f64 * hv as f64;
            }
        }
        y
    }

    #[test]
    fn matches_direct_convolution() {
        let mut rng = Lcg(42);
        for &ir_len in &[1usize, 7, 63, 64, 65, 1000, 4097] {
            for &block in &[16usize, 64, 256] {
                let h: Vec<f32> = (0..ir_len).map(|_| rng.next_f32() * 0.5).collect();
                let x: Vec<f32> = (0..3000).map(|_| rng.next_f32()).collect();
                let reference = direct(&x, &h);

                let mut sc = StreamConvolver::new(&h, block);
                let lat = sc.latency();
                let total = x.len() + ir_len + lat;
                let mut buf: Vec<f32> = x.iter().copied().chain(std::iter::repeat(0.0)).take(total).collect();
                // Découpe en tampons de tailles irrégulières, comme un hôte réel.
                let mut pos = 0;
                while pos < buf.len() {
                    let n = (1 + rng.next_usize(300)).min(buf.len() - pos);
                    sc.process(&mut buf[pos..pos + n]);
                    pos += n;
                }
                assert!(buf[..lat].iter().all(|&v| v == 0.0));
                for (k, &r) in reference.iter().enumerate() {
                    let got = buf[k + lat] as f64;
                    assert!(
                        (got - r).abs() < 2e-4 * (1.0 + r.abs()),
                        "ir={ir_len} bloc={block} n={k} attendu {r} obtenu {got}"
                    );
                }
            }
        }
    }

    #[test]
    fn exact_blocks_have_zero_latency() {
        let h = [0.0f32, 1.0, 0.5];
        let mut c = PartitionedConvolver::new(&h, 4);
        let mut out = [0.0f32; 4];
        c.process_block(&[1.0, 0.0, 0.0, 0.0], &mut out);
        let expected = [0.0, 1.0, 0.5, 0.0];
        for (a, b) in out.iter().zip(expected) {
            assert!((a - b).abs() < 1e-6, "{out:?}");
        }
    }

    #[test]
    fn reset_clears_history() {
        let h = vec![1.0f32; 100];
        let mut sc = StreamConvolver::new(&h, 32);
        let mut buf = vec![1.0f32; 200];
        sc.process(&mut buf);
        sc.reset();
        let mut silence = vec![0.0f32; 200];
        sc.process(&mut silence);
        assert!(silence.iter().all(|&v| v == 0.0));
    }
}
