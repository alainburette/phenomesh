use crate::sample::SplitMix64;

pub const MAX_EXACT_LABELLINGS: u64 = 10_000;
pub const RANDOM_LABELLINGS: usize = 9_999;
const RELATIVE_TIE: f64 = 1e-9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    One,
    Two,
}

impl Group {
    pub fn index(self) -> usize {
        match self {
            Group::One => 0,
            Group::Two => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Distances {
    n: usize,
    d: Vec<f64>,
}

impl Distances {
    pub fn new(n: usize) -> Distances {
        Distances {
            n,
            d: vec![f64::NAN; n * n],
        }
    }

    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    pub fn set(&mut self, i: usize, j: usize, value: f64) {
        self.d[i * self.n + j] = value;
        self.d[j * self.n + i] = value;
    }

    pub fn get(&self, i: usize, j: usize) -> f64 {
        self.d[i * self.n + j]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Means {
    pub within: [f64; 2],
    pub between: f64,
    pub pairs: [usize; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Test {
    pub pseudo_f: f64,
    pub p: f64,
    pub labellings: u64,
    pub exact: bool,
    pub smallest_p: f64,
    pub sizes: [usize; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoTest {
    TooFew,
    Missing(usize, usize),
}

fn sums_of_squares(d: &Distances, members: &[usize], in_group_two: &[bool]) -> (f64, f64) {
    let size = |g: bool| in_group_two.iter().filter(|s| **s == g).count() as f64;
    let sizes = [size(false), size(true)];
    let mut total = 0.0;
    let mut within = [0.0; 2];
    for a in 0..members.len() {
        for b in a + 1..members.len() {
            let sq = d.get(members[a], members[b]).powi(2);
            total += sq;
            if in_group_two[a] == in_group_two[b] {
                within[usize::from(in_group_two[a])] += sq;
            }
        }
    }
    let n = members.len() as f64;
    let ss_total = total / n;
    let ss_within = within[0] / sizes[0] + within[1] / sizes[1];
    (ss_total - ss_within, ss_within)
}

pub fn pseudo_f(d: &Distances, members: &[usize], in_group_two: &[bool]) -> f64 {
    let (between, within) = sums_of_squares(d, members, in_group_two);
    let df_within = members.len() as f64 - 2.0;
    if within <= 0.0 {
        return if between > 0.0 {
            f64::INFINITY
        } else {
            f64::NAN
        };
    }
    between / (within / df_within)
}

fn members(groups: &[Option<Group>]) -> (Vec<usize>, Vec<bool>) {
    groups
        .iter()
        .enumerate()
        .filter_map(|(i, g)| g.map(|g| (i, g == Group::Two)))
        .unzip()
}

fn check(d: &Distances, members: &[usize], in_group_two: &[bool]) -> Result<[usize; 2], NoTest> {
    let n2 = in_group_two.iter().filter(|s| **s).count();
    let sizes = [members.len() - n2, n2];
    if sizes.iter().any(|&s| s < 2) {
        return Err(NoTest::TooFew);
    }
    for a in 0..members.len() {
        for b in a + 1..members.len() {
            if !d.get(members[a], members[b]).is_finite() {
                return Err(NoTest::Missing(members[a], members[b]));
            }
        }
    }
    Ok(sizes)
}

pub fn means(d: &Distances, groups: &[Option<Group>]) -> Result<Means, NoTest> {
    let (members, in_group_two) = members(groups);
    check(d, &members, &in_group_two)?;
    let mut sums = [0.0; 3];
    let mut counts = [0usize; 3];
    for a in 0..members.len() {
        for b in a + 1..members.len() {
            let k = if in_group_two[a] != in_group_two[b] {
                2
            } else {
                usize::from(in_group_two[a])
            };
            sums[k] += d.get(members[a], members[b]);
            counts[k] += 1;
        }
    }
    let mean = |k: usize| sums[k] / counts[k] as f64;
    Ok(Means {
        within: [mean(0), mean(1)],
        between: mean(2),
        pairs: counts,
    })
}

fn at_least(f: f64, than: f64) -> bool {
    f >= than - RELATIVE_TIE * than.abs()
}

fn choose(n: usize, k: usize) -> Option<u64> {
    let k = k.min(n - k);
    (0..k).try_fold(1u64, |acc, i| {
        Some(acc.checked_mul((n - i) as u64)? / (i as u64 + 1))
    })
}

fn combinations(n: usize, k: usize) -> impl Iterator<Item = Vec<usize>> {
    let mut next = Some((0..k).collect::<Vec<usize>>());
    std::iter::from_fn(move || {
        let pick = next.take()?;
        if let Some(i) = (0..k).rev().find(|&i| pick[i] < n - k + i) {
            let mut after = pick.clone();
            after[i] += 1;
            for j in i + 1..k {
                after[j] = after[j - 1] + 1;
            }
            next = Some(after);
        }
        Some(pick)
    })
}

const SEED: u64 = 0x5048_454E_4F4D_4553;

pub fn permanova(d: &Distances, groups: &[Option<Group>]) -> Result<Test, NoTest> {
    let (members, in_group_two) = members(groups);
    let sizes = check(d, &members, &in_group_two)?;
    let observed = pseudo_f(d, &members, &in_group_two);
    let n = members.len();
    if choose(n, sizes[1]).is_some_and(|total| total <= MAX_EXACT_LABELLINGS) {
        let fs: Vec<f64> = combinations(n, sizes[1])
            .map(|pick| {
                let mut label = vec![false; n];
                for i in pick {
                    label[i] = true;
                }
                pseudo_f(d, &members, &label)
            })
            .collect();
        let count = |than: f64| fs.iter().filter(|&&f| at_least(f, than)).count();
        let largest = fs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let total = fs.len() as u64;
        Ok(Test {
            pseudo_f: observed,
            p: count(observed) as f64 / total as f64,
            labellings: total,
            exact: true,
            smallest_p: count(largest) as f64 / total as f64,
            sizes,
        })
    } else {
        let mut rng = SplitMix64(SEED);
        let mut label = in_group_two.clone();
        let mut hits = 1;
        for _ in 0..RANDOM_LABELLINGS {
            for i in (1..n).rev() {
                label.swap(i, rng.below(i + 1));
            }
            if at_least(pseudo_f(d, &members, &label), observed) {
                hits += 1;
            }
        }
        let total = RANDOM_LABELLINGS as u64 + 1;
        Ok(Test {
            pseudo_f: observed,
            p: hits as f64 / total as f64,
            labellings: total,
            exact: false,
            smallest_p: 1.0 / total as f64,
            sizes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_a_line(xs: &[f64]) -> Distances {
        let mut d = Distances::new(xs.len());
        for i in 0..xs.len() {
            for j in i + 1..xs.len() {
                d.set(i, j, (xs[i] - xs[j]).abs());
            }
        }
        d
    }

    fn two_groups(sizes: [usize; 2]) -> Vec<Option<Group>> {
        std::iter::repeat_n(Some(Group::One), sizes[0])
            .chain(std::iter::repeat_n(Some(Group::Two), sizes[1]))
            .collect()
    }

    fn anova_f(a: &[f64], b: &[f64]) -> f64 {
        let mean = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
        let all: Vec<f64> = a.iter().chain(b).copied().collect();
        let grand = mean(&all);
        let between =
            a.len() as f64 * (mean(a) - grand).powi(2) + b.len() as f64 * (mean(b) - grand).powi(2);
        let within: f64 = a.iter().map(|x| (x - mean(a)).powi(2)).sum::<f64>()
            + b.iter().map(|x| (x - mean(b)).powi(2)).sum::<f64>();
        between / (within / (all.len() as f64 - 2.0))
    }

    #[test]
    fn on_numbers_along_a_line_the_pseudo_f_is_the_anova_f() {
        let (a, b) = ([1.0, 2.5, 3.0, 4.2, 2.2], [3.0, 5.1, 6.0, 8.0]);
        let xs: Vec<f64> = a.iter().chain(&b).copied().collect();
        let d = on_a_line(&xs);
        let groups = two_groups([5, 4]);
        let test = permanova(&d, &groups).unwrap();
        let expected = anova_f(&a, &b);
        assert!(
            (test.pseudo_f - expected).abs() < 1e-9 * expected,
            "{} against {expected}",
            test.pseudo_f
        );
        assert!(test.exact);
        assert_eq!(test.labellings, 126);
        assert_eq!(test.sizes, [5, 4]);
    }

    #[test]
    fn four_and_four_apart_reach_the_smallest_p_of_two_in_seventy() {
        let xs = [1.0, 1.2, 0.9, 1.1, 9.0, 9.3, 8.8, 9.1];
        let test = permanova(&on_a_line(&xs), &two_groups([4, 4])).unwrap();
        assert_eq!(test.labellings, 70);
        assert!(
            (test.p - 2.0 / 70.0).abs() < 1e-12,
            "the mirror labelling ties: {test:?}"
        );
        assert!((test.smallest_p - 2.0 / 70.0).abs() < 1e-12);

        let means = means(&on_a_line(&xs), &two_groups([4, 4])).unwrap();
        assert_eq!(means.pairs, [6, 6, 16]);
        assert!(means.between > 7.0 && means.within[0] < 0.5 && means.within[1] < 0.6);
    }

    #[test]
    fn unequal_groups_have_no_mirror_and_mixed_groups_give_a_large_p() {
        let xs = [1.0, 1.2, 0.9, 9.0, 9.3];
        let test = permanova(&on_a_line(&xs), &two_groups([3, 2])).unwrap();
        assert_eq!(test.labellings, 10);
        assert!((test.p - 0.1).abs() < 1e-12);
        assert!((test.smallest_p - 0.1).abs() < 1e-12);

        let mixed = [1.0, 9.0, 1.1, 9.2, 0.9, 9.1];
        let test = permanova(&on_a_line(&mixed), &two_groups([3, 3])).unwrap();
        assert!(test.p > 0.5, "{test:?}");
    }

    #[test]
    fn many_animals_use_a_fixed_random_sample() {
        let xs: Vec<f64> = (0..20)
            .map(|i| {
                if i < 10 {
                    i as f64 * 0.1
                } else {
                    5.0 + i as f64 * 0.1
                }
            })
            .collect();
        let d = on_a_line(&xs);
        let groups = two_groups([10, 10]);
        let test = permanova(&d, &groups).unwrap();
        assert!(!test.exact);
        assert_eq!(test.labellings, 10_000);
        assert!((test.p - 1.0 / 10_000.0).abs() < 1e-12);
        assert_eq!(permanova(&d, &groups), Ok(test), "the same every time");
    }

    #[test]
    fn overlapping_groups_give_a_fixed_p_over_every_labelling() {
        let xs = [1.0, 2.5, 3.0, 4.2, 2.2, 1.8, 3.6, 2.9, 4.5];
        let test = permanova(&on_a_line(&xs), &two_groups([5, 4])).unwrap();
        assert!(test.exact);
        assert_eq!(test.labellings, 126);
        assert_eq!(test.p, 57.0 / 126.0, "{test:?}");
    }

    #[test]
    fn overlapping_groups_give_a_fixed_p_over_the_random_sample() {
        let a = [1.0, 2.0, 3.5, 4.0, 5.2, 6.1, 7.3, 8.0];
        let b = [1.5, 2.8, 3.9, 5.0, 6.5, 7.0, 8.4, 9.9];
        let xs: Vec<f64> = a.iter().chain(&b).copied().collect();
        let test = permanova(&on_a_line(&xs), &two_groups([8, 8])).unwrap();
        assert!(!test.exact);
        assert_eq!(test.labellings, 10_000);
        assert_eq!(test.p, 4689.0 / 10_000.0, "{test:?}");
    }

    #[test]
    fn labellings_too_many_to_count_in_u64_steps_take_the_random_sample() {
        let xs: Vec<f64> = (0..63)
            .map(|i| f64::from(i % 7) + 0.1 * f64::from(i))
            .collect();
        let test = permanova(&on_a_line(&xs), &two_groups([32, 31])).unwrap();
        assert!(!test.exact);
        assert_eq!(test.labellings, 10_000);
    }

    #[test]
    fn choose_is_exact_until_a_step_overflows_u64() {
        assert_eq!(choose(9, 5), Some(126));
        assert_eq!(choose(62, 31), Some(465_428_353_255_261_088));
        assert_eq!(choose(63, 31), None);
        assert_eq!(choose(1 << 32, 2), Some(9_223_372_034_707_292_160));
        assert_eq!(choose((1 << 32) + 1, 2), None);
    }

    #[test]
    fn combinations_step_in_lexicographic_order() {
        assert_eq!(
            combinations(4, 2).collect::<Vec<_>>(),
            [[0, 1], [0, 2], [0, 3], [1, 2], [1, 3], [2, 3]].map(Vec::from)
        );
        assert_eq!(combinations(9, 4).count(), 126);
        assert_eq!(
            combinations(3, 0).collect::<Vec<_>>(),
            [Vec::<usize>::new()]
        );
    }

    #[test]
    fn a_distance_reads_the_same_both_ways() {
        let mut d = Distances::new(3);
        d.set(2, 0, 4.5);
        assert_eq!((d.get(0, 2), d.get(2, 0)), (4.5, 4.5));
        assert!(d.get(0, 1).is_nan() && d.get(1, 0).is_nan());
    }

    #[test]
    fn ungrouped_animals_are_left_out_and_gaps_or_lone_animals_refuse_the_test() {
        let mut d = on_a_line(&[1.0, 1.1, 50.0, 9.0, 9.2]);
        let (one, two) = (Some(Group::One), Some(Group::Two));
        let groups = [one, one, None, two, two];
        let with_outlier = permanova(&d, &groups).unwrap();
        let without = permanova(&on_a_line(&[1.0, 1.1, 9.0, 9.2]), &two_groups([2, 2])).unwrap();
        assert!((with_outlier.pseudo_f - without.pseudo_f).abs() < 1e-9);

        assert_eq!(
            permanova(&d, &[one, one, two, None, None]),
            Err(NoTest::TooFew)
        );
        d.set(1, 3, f64::NAN);
        assert_eq!(permanova(&d, &groups), Err(NoTest::Missing(1, 3)));
        d.set(2, 4, f64::NAN);
        assert!(permanova(&d, &groups).is_err(), "still missing 1–3");
        assert_eq!(means(&d, &groups), Err(NoTest::Missing(1, 3)));
    }
}
