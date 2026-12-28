//! Windows a veces pierde trocitos del audio de un solo programa: llegan mudos o no llegan, y suena
//! entrecortado. El audio general no falla, así que cada hueco se tapa con ese mismo instante de ahí.
//! Solo se usa si alrededor del hueco los dos suenan igual; si no, se deja como está.

use crate::audio::Queue;

/// Huecos que se tapan, en muestras: de 2 a 150 ms.
const SHORT: usize = 96;
const LONG: usize = 7_200;
/// Cuánto sonido de cada lado se compara.
const SIDE: usize = 480;
/// Desfase máximo entre los dos audios.
const REACH: i64 = 1_440;
/// Parecido mínimo (1: idénticos).
const ALIKE: f32 = 0.5;

#[derive(Default)]
pub struct Mender {
    /// Hasta dónde está ya mirado.
    seen: i64,
    /// Desfase del último remiendo: casi siempre vale para el siguiente.
    shift: i64,
    pub filled: u32,
}

/// Parecido y diferencia de volumen con el audio general desplazado `shift`.
fn compare(near: &[(i64, [f32; 2])], whole: &Queue, shift: i64) -> (f32, f32) {
    let (mut ab, mut aa, mut bb) = (0f32, 0f32, 1e-12f32);
    for (at, a) in near {
        let b = whole.get(at + shift).unwrap_or_default();
        ab += a[0] * b[0] + a[1] * b[1];
        aa += a[0] * a[0] + a[1] * a[1];
        bb += b[0] * b[0] + b[1] * b[1];
    }
    // Así lo que suene además en el general no baja el volumen del remiendo.
    (ab / (aa * bb).sqrt().max(1e-12), aa / ab.max(1e-12))
}

impl Mender {
    fn best(&self, near: &[(i64, [f32; 2])], whole: &Queue) -> Option<(i64, f32)> {
        let pick = |list: &mut dyn Iterator<Item = i64>, near: &[(i64, [f32; 2])]| {
            list.map(|s| (s, compare(near, whole, s))).max_by(|a, b| a.1 .0.total_cmp(&b.1 .0)).unwrap()
        };
        let mut r = pick(&mut (self.shift - 2..=self.shift + 2), near);
        if r.1 .0 < 0.95 {
            // La búsqueda completa, con una muestra de cada tres.
            let few: Vec<_> = near.iter().step_by(3).copied().collect();
            let far = pick(&mut (-REACH..=REACH), &few);
            let far = pick(&mut (far.0 - 2..=far.0 + 2), near);
            if far.1 .0 > r.1 .0 {
                r = far;
            }
        }
        (r.1 .0 >= ALIKE).then_some((r.0, r.1 .1))
    }

    /// Tapa los huecos de `one` con `whole`. `emitted`: lo que ya se mezcló.
    pub fn mend(&mut self, one: &mut Queue, whole: &Queue, emitted: i64) {
        let mute = |s: &[f32; 2]| s[0].abs() < 1e-7 && s[1].abs() < 1e-7;
        let len = one.data.len();
        let mut i = (self.seen - one.start).clamp(0, len as i64) as usize;
        while i < len {
            if !mute(&one.data[i]) {
                i += 1;
                continue;
            }
            let a = i;
            while i < len && mute(&one.data[i]) {
                i += 1;
            }
            let b = i;
            let tried = a > 0 && b - a >= SHORT && b - a <= LONG;
            // Sigue abierto, o aún falta sonido de después para comparar: se espera si queda margen.
            let early = b == len || tried && (b + SIDE > len || whole.end() < one.start + (b + SIDE) as i64 + REACH);
            if early && b - a <= LONG && one.start + a as i64 - emitted > 1_920 {
                self.seen = one.start + a as i64;
                return;
            }
            if !tried || b == len {
                continue;
            }
            let near: Vec<_> = (a.saturating_sub(SIDE)..a).chain(b..(b + SIDE).min(len)).map(|k| (one.start + k as i64, one.data[k])).collect();
            if let Some((shift, gain)) = self.best(&near, whole) {
                self.shift = shift;
                self.filled += 1;
                for k in a..b {
                    if let Some(s) = whole.get(one.start + k as i64 + shift) {
                        one.data[k] = [s[0] * gain, s[1] * gain];
                    }
                }
            }
        }
        self.seen = one.start + len as i64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ruido que no se repite, como el de un juego.
    fn noise(n: usize, seed: u32) -> Vec<[f32; 2]> {
        let mut x = seed;
        let mut low = 0f32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                low = low * 0.8 + (x >> 16) as f32 / 65_536.0 * 0.2 - 0.1;
                [low, low * 0.5]
            })
            .collect()
    }

    fn queue(v: &[[f32; 2]]) -> Queue {
        let mut q = Queue::default();
        q.data.extend(v);
        q
    }

    #[test]
    fn tapa_los_trozos_que_faltan() {
        let real = noise(48_000, 7);
        // El general llega 130 muestras después, al doble de volumen y con otro programa de fondo.
        let other = noise(48_000, 99);
        let mut whole = vec![[0.0; 2]; 130];
        whole.extend(real.iter().zip(&other).map(|(a, b)| [a[0] * 2.0 + b[0] * 0.1, a[1] * 2.0 + b[1] * 0.1]));
        let mut bad = real.clone();
        for k in [20, 22, 24, 26, 60, 62] {
            bad[k * 480..(k + 1) * 480].fill([0.0; 2]);
        }
        let mut q = queue(&bad);
        let mut m = Mender::default();
        m.mend(&mut q, &queue(&whole), 0);
        assert_eq!((m.filled, m.shift), (6, 130));
        let worst = q.data.iter().zip(&real).fold(0f32, |w, (a, b)| w.max((a[0] - b[0]).abs()));
        assert!(worst < 0.03, "{worst}");
    }

    #[test]
    fn no_mete_el_sonido_de_otros() {
        let mut bad = noise(9_600, 7);
        bad[4_800..5_280].fill([0.0; 2]);
        let mut q = queue(&bad);
        let mut m = Mender::default();
        m.mend(&mut q, &queue(&noise(9_600, 99)), 0);
        assert_eq!(m.filled, 0);
        assert!(q.data.iter().zip(&bad).all(|(a, b)| a == b));
    }

    #[test]
    fn espera_a_que_el_hueco_se_cierre() {
        let real = noise(19_200, 7);
        let mut bad = real.clone();
        bad[9_600..10_080].fill([0.0; 2]);
        let (mut q, whole) = (queue(&bad[..10_080]), queue(&real));
        let mut m = Mender::default();
        m.mend(&mut q, &whole, 0);
        assert_eq!(m.filled, 0);
        q.data.extend(&bad[10_080..12_000]);
        m.mend(&mut q, &whole, 0);
        assert_eq!(m.filled, 1);
    }
}
