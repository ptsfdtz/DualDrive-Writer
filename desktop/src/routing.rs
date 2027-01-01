//! Keep glyph order and move each ink polyline intact, optionally reversed.
//! A state ends at an oriented stroke. Its low bit selects the direction.
use crate::motion::{CENTER, P};
use std::cmp::Ordering;

const EXACT_LIMIT: usize = 8;

// Integer microseconds make equal tick costs compare exactly, even across
// many glyphs. In distance mode all time components are zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
struct Cost {
    us: u64,
    mm: f64,
}

impl Cost {
    fn cmp(self, other: Self) -> Ordering {
        self.us
            .cmp(&other.us)
            .then_with(|| self.mm.total_cmp(&other.mm))
    }
}

impl std::ops::Add for Cost {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self {
            us: self.us.saturating_add(rhs.us),
            mm: self.mm + rhs.mm,
        }
    }
}

fn gap(a: P, b: P, by_time: bool, edge: bool) -> Cost {
    let mm = (f64::from(a.0) - f64::from(b.0)).hypot(f64::from(a.1) - f64::from(b.1));
    let us = if by_time {
        // 250 mm/s travel, 2500 mm/s² ramps. Only the switch overhead
        // is halved on the trips to and from the centre.
        // Express Txy directly in 5 ms ticks to avoid rounding an exact
        // multiple up by one sample through a seconds conversion.
        let ticks = if mm <= 25. {
            8. * mm.sqrt()
        } else {
            mm / 1.25 + 20.
        }
        .ceil() as u64;
        let xy = ticks.saturating_mul(6075); // 5 ms × 1.215
        let divisor = if edge { 2 } else { 1 };
        (225_000 / divisor).max(xy.saturating_add(143_000 / divisor))
    } else {
        0
    };
    Cost { us, mm }
}

struct Candidate {
    cost: Cost,
    end: P,
    parent: usize,
    order: Vec<usize>,
}

struct Glyph {
    // start[i ^ 1] is the end of oriented stroke i.
    start: Vec<P>,
    entry: Vec<(Cost, usize)>,
    by_time: bool,
}

impl Glyph {
    fn link(&self, a: usize, b: usize) -> Cost {
        gap(self.start[a ^ 1], self.start[b], self.by_time, false)
    }

    fn candidate(&self, order: Vec<usize>) -> Candidate {
        let (mut cost, parent) = self.entry[order[0]];
        for pair in order.windows(2) {
            cost = cost + self.link(pair[0], pair[1]);
        }
        Candidate {
            cost,
            parent,
            end: self.start[order[order.len() - 1] ^ 1],
            order,
        }
    }

    // Held–Karp within one glyph. Keep the best route to *each* possible
    // end so that the next glyph can select its predecessor globally.
    fn exact(&self) -> Vec<Candidate> {
        let width = self.start.len();
        let all = (1 << (width / 2)) - 1;
        let links: Vec<_> = (0..width)
            .flat_map(|a| (0..width).map(move |b| self.link(a, b)))
            .collect();
        let mut dp = vec![
            (
                Cost {
                    us: u64::MAX,
                    mm: f64::INFINITY
                },
                usize::MAX
            );
            (all + 1) * width
        ];
        for (i, &(cost, _)) in self.entry.iter().enumerate() {
            dp[(1 << (i / 2)) * width + i].0 = cost;
        }
        for mask in 1..all {
            for i in 0..width {
                if mask & (1 << (i / 2)) == 0 {
                    continue;
                }
                let prev = dp[mask * width + i].0;
                for j in 0..width {
                    let bit = 1 << (j / 2);
                    if mask & bit != 0 {
                        continue;
                    }
                    let cost = prev + links[i * width + j];
                    let next = &mut dp[(mask | bit) * width + j];
                    if cost < next.0 {
                        *next = (cost, i);
                    }
                }
            }
        }
        (0..width)
            .map(|mut i| {
                let mut order = Vec::with_capacity(width / 2);
                let mut mask = all;
                while mask != 0 {
                    order.push(i);
                    let prev = dp[mask * width + i].1;
                    mask ^= 1 << (i / 2);
                    i = prev;
                }
                order.reverse();
                self.candidate(order)
            })
            .collect()
    }

    // For a complex glyph include its original route as a baseline, then
    // try nearest neighbours and bounded 2-opt. A block reversal flips
    // every stroke in the block, leaving the internal travel costs intact.
    fn approximate(&self) -> Vec<Candidate> {
        let n = self.start.len() / 2;
        let original: Vec<_> = (0..n).map(|i| 2 * i).collect();
        let mut choices = vec![self.candidate(original.clone())];
        let mut order = Vec::with_capacity(n);
        let mut used = vec![false; n];
        while order.len() < n {
            let cost = |i| match order.last() {
                Some(&a) => self.link(a, i),
                None => self.entry[i].0,
            };
            let next = (0..2 * n)
                .filter(|i| !used[i / 2])
                .min_by(|&a, &b| cost(a).cmp(cost(b)))
                .unwrap();
            used[next / 2] = true;
            order.push(next);
        }
        for mut route in [original, order] {
            for _ in 0..2 {
                for i in 0..n {
                    let left = |s: usize| {
                        if i == 0 {
                            self.entry[s].0
                        } else {
                            self.link(route[i - 1], s)
                        }
                    };
                    let mut best = None;
                    for j in i..n {
                        let right = |s| {
                            if j + 1 == n {
                                Cost::default()
                            } else {
                                self.link(s, route[j + 1])
                            }
                        };
                        let old = left(route[i]) + right(route[j]);
                        let new = left(route[j] ^ 1) + right(route[i] ^ 1);
                        if new < old {
                            best = Some(j);
                            break;
                        }
                    }
                    if let Some(j) = best {
                        reverse(&mut route[i..=j]);
                    }
                }
            }
            choices.push(self.candidate(route.clone()));
            reverse(&mut route);
            choices.push(self.candidate(route));
        }
        choices
    }
}

fn reverse(order: &mut [usize]) {
    order.reverse();
    for i in order {
        *i ^= 1;
    }
}

pub(crate) fn optimize(mut groups: Vec<Vec<Vec<P>>>, by_time: bool) -> Vec<Vec<P>> {
    groups.retain(|g| !g.is_empty());
    if groups.iter().flatten().any(|stroke| {
        stroke.is_empty() || stroke.iter().any(|p| !p.0.is_finite() || !p.1.is_finite())
    }) {
        return groups.into_iter().flatten().collect();
    }
    let mut history = vec![vec![Candidate {
        cost: Cost::default(),
        end: CENTER,
        parent: 0,
        order: Vec::new(),
    }]];
    for strokes in &groups {
        let start: Vec<_> = strokes
            .iter()
            .flat_map(|s| [s[0], s[s.len() - 1]])
            .collect();
        let prev = history.last().unwrap();
        let entry = start
            .iter()
            .map(|&point| {
                prev.iter()
                    .enumerate()
                    .map(|(i, c)| (c.cost + gap(c.end, point, by_time, history.len() == 1), i))
                    .min_by(|a, b| a.0.cmp(b.0))
                    .unwrap()
            })
            .collect();
        let g = Glyph {
            start,
            entry,
            by_time,
        };
        history.push(if strokes.len() <= EXACT_LIMIT {
            g.exact()
        } else {
            g.approximate()
        });
    }
    let total = |c: &Candidate| c.cost + gap(c.end, CENTER, by_time, true);
    let mut last = history
        .last()
        .unwrap()
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| total(a).cmp(total(b)))
        .unwrap()
        .0;
    let mut output = Vec::new();
    for mut strokes in groups.into_iter().rev() {
        let chosen = history.pop().unwrap().swap_remove(last);
        last = chosen.parent;
        for i in chosen.order.into_iter().rev() {
            let mut stroke = std::mem::take(&mut strokes[i / 2]);
            if i & 1 != 0 {
                stroke.reverse();
            }
            output.push(stroke);
        }
    }
    output.reverse();
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f32, y: f32) -> P {
        P(CENTER.0 + x, CENTER.1 + y)
    }

    fn score(route: &[Vec<P>], timed: bool) -> Cost {
        let mut total = Cost::default();
        let mut cursor = CENTER;
        for (i, s) in route.iter().enumerate() {
            total = total + gap(cursor, s[0], timed, i == 0);
            cursor = *s.last().unwrap();
        }
        total + gap(cursor, CENTER, timed, true)
    }

    #[test]
    fn travel_ticks_and_half_switches() {
        assert_eq!(gap(CENTER, CENTER, true, false).us, 225_000);
        assert_eq!(gap(CENTER, CENTER, true, true).us, 112_500);
        assert_eq!(gap(CENTER, p(4., 0.), true, false).us, 240_200);
        assert_eq!(gap(CENTER, p(4., 0.), true, true).us, 168_700);
        assert_eq!(gap(CENTER, p(25., 0.), true, false).us, 386_000);
        assert_eq!(gap(CENTER, p(50., 0.), true, false).us, 507_500);
    }

    #[test]
    fn both_objectives_match_exhaustive_search_across_glyphs() {
        // The least expensive way to finish the first glyph does not
        // provide the best entry to the second one.
        let groups = vec![
            vec![vec![p(9., 1.), p(0., 5.)], vec![p(12., 3.), p(0., 1.)]],
            vec![vec![p(14., 1.), p(11., 0.)], vec![p(3., 3.), p(11., 1.)]],
        ];
        for timed in [false, true] {
            let routed = optimize(groups.clone(), timed);
            assert_eq!(routed, optimize(groups.clone(), timed));
            let actual = score(&routed, timed);
            for variant in 0..64 {
                let mut route: Vec<_> = groups.iter().flatten().cloned().collect();
                if variant & 16 != 0 {
                    route.swap(0, 1);
                }
                if variant & 32 != 0 {
                    route.swap(2, 3);
                }
                for (i, s) in route.iter_mut().enumerate() {
                    if variant & (1 << i) != 0 {
                        s.reverse();
                    }
                }
                assert!(actual <= score(&route, timed));
            }
            if timed {
                assert_eq!(actual.us, 1_061_025);
            } else {
                assert!((actual.mm - 21.12645295).abs() < 1e-7);
            }
        }
    }

    #[test]
    fn complex_glyphs_preserve_every_vertex_and_character_boundary() {
        let large: Vec<_> = (0..18)
            .map(|i| {
                let x = ((i * 11) % 18) as f32;
                vec![p(x, 1.), p(x + 0.7, 2.), p(x, 5.)]
            })
            .collect();
        let last = vec![p(24., 0.), p(23., 1.)];
        let groups = vec![large.clone(), vec![], vec![last.clone()]];
        for timed in [false, true] {
            let route = optimize(groups.clone(), timed);
            assert_eq!(route, optimize(groups.clone(), timed));
            assert_eq!(route.len(), large.len() + 1);
            let original: Vec<_> = groups.iter().flatten().cloned().collect();
            assert!(score(&route, timed) <= score(&original, timed));
            let end = route.last().unwrap();
            assert!(end == &last || end.iter().rev().eq(&last));
            for s in original {
                assert_eq!(
                    route
                        .iter()
                        .filter(|a| **a == s || a.iter().rev().eq(&s))
                        .count(),
                    1
                );
            }
        }
        assert!(optimize(vec![vec![]], true).is_empty());
    }
}
