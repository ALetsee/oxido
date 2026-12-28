//! Relación entre el reloj real y el tiempo del vídeo. Con las pausas, el vídeo no avanza: cada
//! tramo grabado empieza donde acabó el anterior. Todo en unidades de 100 ns.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

struct Segment {
    wall: i64,
    media: i64,
    /// Tiempo de vídeo en el que terminó; `None` si sigue abierto.
    end: Option<i64>,
}

#[derive(Default)]
pub struct Timeline(Mutex<Vec<Segment>>, AtomicI64);

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Place {
    pub media: i64,
    /// Si ese instante se está grabando.
    pub inside: bool,
    /// Tiempo de vídeo en el que acaba su tramo.
    pub limit: i64,
}

impl Timeline {
    pub fn open(&self, wall: i64, media: i64) {
        self.0.lock().unwrap().push(Segment { wall, media, end: None });
    }

    /// Hasta dónde hay fotogramas preparados.
    pub fn reach(&self, media: i64) {
        self.1.store(media, Ordering::Relaxed);
    }

    pub fn reached(&self) -> i64 {
        self.1.load(Ordering::Relaxed)
    }

    pub fn close(&self, media: i64) {
        if let Some(s) = self.0.lock().unwrap().last_mut() {
            s.end.get_or_insert(media);
        }
    }

    pub fn place(&self, wall: i64) -> Place {
        let v = self.0.lock().unwrap();
        let Some(s) = v.iter().rev().find(|s| s.wall <= wall) else {
            return Place { media: 0, inside: false, limit: 0 };
        };
        let media = s.media + wall - s.wall;
        match s.end {
            Some(e) => Place { media: media.min(e), inside: media < e, limit: e },
            None => Place { media, inside: true, limit: i64::MAX },
        }
    }

    /// Cuántos tramos se han cerrado y dónde acabó el último cerrado.
    pub fn closed(&self) -> (usize, i64) {
        let v = self.0.lock().unwrap();
        (v.iter().filter(|s| s.end.is_some()).count(), v.iter().filter_map(|s| s.end).last().unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_pausa_no_cuenta() {
        let t = Timeline::default();
        assert!(!t.place(50).inside);
        t.open(100, 0);
        assert_eq!(t.place(150), Place { media: 50, inside: true, limit: i64::MAX });
        t.close(80); // cerrado hacia atrás: lo posterior a 180 se descarta
        assert_eq!(t.place(170), Place { media: 70, inside: true, limit: 80 });
        assert_eq!(t.place(190), Place { media: 80, inside: false, limit: 80 });
        t.open(1000, 80);
        assert_eq!(t.place(500), Place { media: 80, inside: false, limit: 80 });
        assert_eq!(t.place(1010).media, 90);
        assert_eq!(t.closed(), (1, 80));
        t.close(95);
        t.close(200); // un segundo cierre no cambia nada
        assert_eq!(t.closed(), (2, 95));
    }
}
