//! Cœur DSP de FIR DSP.
//!
//! - [`wav`] / [`impulse`] : lecture des réponses impulsionnelles (WAV 16/24/32 bits int, 32/64 bits float, TXT).
//! - [`eqtext`] : import des filtres texte REW et des `config.txt` Equalizer APO.
//! - [`biquad`] : filtres IIR (formules RBJ), calculés en f64.
//! - [`convolver`] : convolution partitionnée uniforme, sans allocation dans le chemin temps réel.
//! - [`chain`] : chaîne complète d'un canal (préampli → biquads → FIR).
//! - [`analysis`] : réponse en fréquence, gain maximal (préampli automatique).

pub mod analysis;
pub mod biquad;
pub mod chain;
pub mod convolver;
pub mod eqtext;
pub mod impulse;
pub mod wav;
