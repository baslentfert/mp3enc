//! Attack detection and block-type decision (DESIGN §3).

/// *(tune)* energy jump factor between a segment and its two predecessors.
pub const ATTACK_RATIO: f64 = 10.0;
/// *(tune)* minimum high-passed segment energy (int16 units²) for an attack.
pub const ATTACK_FLOOR: f64 = 192.0 * 40.0 * 40.0;

/// `attack[g]` for granules 0..n, OR-ed over channels. PCM is in int16 units.
/// Segment s covers PCM `[192s − 608, 192s − 416)`; granule g checks s = 3g..3g+3
/// (four segments, overlapping the next granule's region by one).
pub fn detect_attacks(channels: &[Vec<f64>], n: usize) -> Vec<bool> {
    let nseg = 3 * n + 4;
    let mut attack = vec![false; n];
    for x in channels {
        let len = x.len() as i64;
        let at = |i: i64| if i >= 0 && i < len { x[i as usize] } else { 0.0 };
        // e[s + 2] = energy of segment s (segments −2, −1 are silent).
        let mut e = vec![0.0f64; nseg + 2];
        for s in 0..nseg {
            let start = 192 * s as i64 - 608;
            if start >= len + 2 {
                break;
            }
            let mut sum = 0.0;
            for i in start.max(0)..(start + 192).min(len + 2) {
                let h = at(i) - 2.0 * at(i - 1) + at(i - 2);
                sum += h * h;
            }
            e[s + 2] = sum;
        }
        for (g, a) in attack.iter_mut().enumerate() {
            for k in 0..4 {
                let s = 3 * g + k + 2;
                let ek = e[s];
                if ek > ATTACK_FLOOR && ek > crate::tuning::get().attack_ratio * e[s - 1].max(e[s - 2]) {
                    *a = true;
                }
            }
        }
    }
    attack
}

/// Block types for granules 0..n from attack flags (needs `attack.len() ≥ n + 1`).
pub fn block_types(attack: &[bool], n: usize) -> Vec<u8> {
    let mut types = Vec::with_capacity(n);
    let mut prev = 0u8;
    for g in 0..n {
        let next = attack.get(g + 1).copied().unwrap_or(false);
        let t = if attack[g] {
            2
        } else if next {
            if prev == 2 { 2 } else { 1 }
        } else if prev == 2 {
            3
        } else {
            0
        };
        types.push(t);
        prev = t;
    }
    types
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions() {
        let a = [false, false, true, false, false, false];
        assert_eq!(block_types(&a, 5), vec![0, 1, 2, 3, 0]);
        let a = [false, true, false, true, false, false];
        assert_eq!(block_types(&a, 5), vec![1, 2, 2, 2, 3]);
    }
}
