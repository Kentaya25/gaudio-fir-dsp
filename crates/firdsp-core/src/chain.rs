//! Chaîne de traitement d'un canal : préampli → biquads → FIR.

use crate::biquad::{Biquad, Coeffs};
use crate::convolver::{PartitionedConvolver, StreamConvolver};

enum Conv {
    None,
    /// Tampons de taille quelconque, latence = taille de bloc.
    Stream(StreamConvolver),
    /// Tampons de taille fixe (ASIO) : latence nulle.
    Fixed { conv: PartitionedConvolver, scratch: Vec<f32> },
}

pub struct ChannelChain {
    gain: f32,
    biquads: Vec<Biquad>,
    conv: Conv,
}

impl ChannelChain {
    /// Chaîne pour des tampons de taille quelconque. `block` : taille des partitions (= latence ajoutée).
    pub fn new(preamp_db: f64, coeffs: &[Coeffs], fir: Option<&[f32]>, block: usize) -> Self {
        Self::build(preamp_db, coeffs, fir.map(|h| Conv::Stream(StreamConvolver::new(h, block))))
    }

    /// Chaîne pour des tampons de taille fixe `block` (cas ASIO) : aucune latence ajoutée.
    /// Un tampon d'une autre taille est traité par morceaux de `block` ; un reste incomplet est mis en silence.
    pub fn new_fixed_block(preamp_db: f64, coeffs: &[Coeffs], fir: Option<&[f32]>, block: usize) -> Self {
        Self::build(
            preamp_db,
            coeffs,
            fir.map(|h| Conv::Fixed { conv: PartitionedConvolver::new(h, block), scratch: vec![0.0; block] }),
        )
    }

    fn build(preamp_db: f64, coeffs: &[Coeffs], conv: Option<Conv>) -> Self {
        ChannelChain {
            gain: 10f64.powf(preamp_db / 20.0) as f32,
            biquads: coeffs.iter().copied().map(Biquad::new).collect(),
            conv: conv.unwrap_or(Conv::None),
        }
    }

    pub fn set_preamp_db(&mut self, preamp_db: f64) {
        self.gain = 10f64.powf(preamp_db / 20.0) as f32;
    }

    /// Latence due au traitement par blocs (hors retard propre du filtre, ex. phase linéaire).
    pub fn latency(&self) -> usize {
        match &self.conv {
            Conv::Stream(c) => c.latency(),
            _ => 0,
        }
    }

    /// Traitement sur place, compatible temps réel (aucune allocation).
    pub fn process(&mut self, buf: &mut [f32]) {
        if self.gain != 1.0 {
            for s in buf.iter_mut() {
                *s *= self.gain;
            }
        }
        for bq in &mut self.biquads {
            bq.process(buf);
        }
        match &mut self.conv {
            Conv::None => {}
            Conv::Stream(c) => c.process(buf),
            Conv::Fixed { conv, scratch } => {
                for chunk in buf.chunks_mut(scratch.len()) {
                    if chunk.len() == scratch.len() {
                        scratch.copy_from_slice(chunk);
                        conv.process_block(scratch, chunk);
                    } else {
                        chunk.fill(0.0);
                    }
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.biquads.iter_mut().for_each(Biquad::reset);
        match &mut self.conv {
            Conv::None => {}
            Conv::Stream(c) => c.reset(),
            Conv::Fixed { conv, .. } => conv.reset(),
        }
    }

    /// Réponse impulsionnelle de la chaîne sur `len` échantillons (latence de bloc retirée).
    /// Remet la chaîne à zéro avant et après.
    pub fn impulse_response(&mut self, len: usize) -> Vec<f32> {
        self.reset();
        let lat = self.latency();
        let step = match &self.conv {
            Conv::Fixed { scratch, .. } => scratch.len(),
            _ => 4096,
        };
        let mut buf = vec![0.0f32; (len + lat).div_ceil(step) * step];
        buf[0] = 1.0;
        for chunk in buf.chunks_mut(step) {
            self.process(chunk);
        }
        self.reset();
        buf.drain(..lat);
        buf.truncate(len);
        buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_response_combines_gain_and_fir() {
        let fir = [0.0f32, 0.0, 1.0, -0.5];
        let expected = [0.0, 0.0, 0.5, -0.25, 0.0, 0.0, 0.0, 0.0];
        for mut ch in [
            ChannelChain::new(-6.0206, &[], Some(&fir), 64),
            ChannelChain::new_fixed_block(-6.0206, &[], Some(&fir), 32),
        ] {
            let ir = ch.impulse_response(8);
            assert_eq!(ir.len(), 8);
            for (a, b) in ir.iter().zip(expected) {
                assert!((a - b).abs() < 1e-4, "{ir:?}");
            }
        }
    }

    #[test]
    fn fixed_block_has_zero_latency() {
        let mut ch = ChannelChain::new_fixed_block(0.0, &[], Some(&[1.0, 0.5]), 4);
        assert_eq!(ch.latency(), 0);
        let mut buf = [1.0, 0.0, 0.0, 0.0];
        ch.process(&mut buf);
        assert!((buf[0] - 1.0).abs() < 1e-6 && (buf[1] - 0.5).abs() < 1e-6, "{buf:?}");
    }

    #[test]
    fn no_fir_means_no_latency() {
        let ch = ChannelChain::new(0.0, &[Coeffs::IDENTITY], None, 256);
        assert_eq!(ch.latency(), 0);
    }
}
