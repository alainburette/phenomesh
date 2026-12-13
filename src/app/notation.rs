use crate::metrics::Unit;

pub const MISSING: &str = "n/a";

pub const MINUS: char = '\u{2212}';

const POWER_OF_TEN_FROM: i32 = 6;

#[derive(Clone, Copy)]
pub struct Measure<'a> {
    unit: Unit,
    length_unit: &'a str,
}

impl<'a> Measure<'a> {
    pub fn new(unit: Unit, length_unit: &'a str) -> Self {
        Measure { unit, length_unit }
    }

    pub fn suffix(self) -> String {
        let length_unit = self.length_unit;
        match self.unit {
            Unit::Length | Unit::Area | Unit::Volume if length_unit.is_empty() => String::new(),
            Unit::Length => length_unit.to_string(),
            Unit::Area => format!("{length_unit}²"),
            Unit::Volume => format!("{length_unit}³"),
            Unit::Degrees => "°".to_string(),
            Unit::Ratio | Unit::Bool => String::new(),
        }
    }
}

pub fn quantity(v: Option<f64>, measure: Measure) -> String {
    let Some(v) = v.filter(|v| v.is_finite()) else {
        return MISSING.to_string();
    };
    with_unit(number(v, measure.unit), measure)
}

pub fn with_unit(numbers: String, measure: Measure) -> String {
    match (measure.unit, measure.suffix()) {
        (Unit::Degrees, suffix) => numbers + &suffix,
        (_, suffix) if suffix.is_empty() => numbers,
        (_, suffix) => format!("{numbers} {suffix}"),
    }
}

pub fn number(v: f64, unit: Unit) -> String {
    if !v.is_finite() {
        return MISSING.to_string();
    }
    with_typographic_minus(plain_number(v, unit))
}

fn with_typographic_minus(text: String) -> String {
    match text.strip_prefix('-') {
        Some(rest) => format!("{MINUS}{rest}"),
        None => text,
    }
}

fn plain_number(v: f64, unit: Unit) -> String {
    match unit {
        Unit::Length | Unit::Area | Unit::Volume => significant(v),
        Unit::Degrees => decimals(v, 2),
        Unit::Ratio if v.abs() < 10f64.powi(POWER_OF_TEN_FROM) => decimals(v, 4),
        Unit::Ratio => significant(v),
        Unit::Bool => if v >= 0.5 { "yes" } else { "no" }.to_string(),
    }
}

pub fn row(values: &[Option<f64>], unit: Unit) -> Vec<Option<String>> {
    let lengthlike = matches!(unit, Unit::Length | Unit::Area | Unit::Volume);
    let largest = values
        .iter()
        .flatten()
        .filter(|v| v.is_finite())
        .map(|v| v.abs())
        .fold(None, |most: Option<f64>, v| {
            Some(most.map_or(v, |m| m.max(v)))
        });
    let plain = largest.filter(|&v| v < 10f64.powi(POWER_OF_TEN_FROM) && lengthlike);
    values
        .iter()
        .map(|v| {
            let v = (*v)?;
            Some(match plain {
                Some(largest) if v.is_finite() && rounds_to_something(v, largest) => {
                    with_typographic_minus(decimals(v, significant_places(largest)))
                }
                _ => number(v, unit),
            })
        })
        .collect()
}

pub fn cell_as_row_writes(values: &[Option<f64>], column: usize, unit: Unit) -> Option<String> {
    let finite = values.get(column)?.is_some_and(f64::is_finite);
    if !finite {
        return None;
    }
    row(values, unit).swap_remove(column)
}

fn rounds_to_something(v: f64, largest: f64) -> bool {
    let step = 10f64.powi(-(significant_places(largest) as i32));
    v == 0.0 || v.abs() >= step / 2.0
}

pub fn percent(share: f64) -> String {
    let p = share * 100.0;
    if !p.is_finite() {
        MISSING.to_string()
    } else if p < 9.95 {
        format!("{p:.1}\u{a0}%")
    } else {
        format!("{p:.0}\u{a0}%")
    }
}

pub fn count(n: u64) -> String {
    let digits = n.to_string();
    if digits.len() <= 4 {
        return digits;
    }
    let mut grouped = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push('\u{a0}');
        }
        grouped.push(d);
    }
    grouped
}

pub fn parse(text: &str) -> Option<f64> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c == MINUS { '-' } else { c })
        .collect();
    let Some((mantissa, power)) = text.split_once("×10") else {
        return text.parse().ok().filter(|v: &f64| v.is_finite());
    };
    let power: String = power
        .chars()
        .map(|c| SUPERSCRIPT_DIGITS.iter().position(|&d| d == c))
        .map(|d| d.and_then(|d| char::from_digit(d as u32, 10)))
        .collect::<Option<_>>()?;
    let value = mantissa.parse::<f64>().ok()? * 10f64.powi(power.parse().ok()?);
    Some(value).filter(|v| v.is_finite())
}

pub fn scale_factor(scale: f64) -> String {
    format!("×{}", number(scale, Unit::Ratio))
}

/// Small values stay plain decimals: the figure font has no superscript minus for a negative
/// power.
fn significant(v: f64) -> String {
    if v == 0.0 {
        return "0".to_string();
    }
    let sign = if v < 0.0 { "-" } else { "" };
    let (mantissa, power) = four_figures(v.abs());
    if power >= POWER_OF_TEN_FROM {
        return format!("{sign}{mantissa} × 10{}", superscript(power));
    }
    format!("{sign}{:.places$}", v.abs(), places = significant_places(v))
}

pub fn significant_places(v: f64) -> usize {
    if v == 0.0 || !v.is_finite() {
        return 0;
    }
    usize::try_from(3 - four_figures(v.abs()).1).unwrap_or(0)
}

fn four_figures(v: f64) -> (String, i32) {
    let rounded = format!("{v:.3e}");
    let (mantissa, power) = rounded.split_once('e').expect("Rust writes an exponent");
    let power = power.parse().expect("the exponent is an integer");
    (mantissa.to_string(), power)
}

fn decimals(v: f64, places: usize) -> String {
    let text = format!("{v:.places$}");
    match text.strip_prefix('-') {
        Some(rest) if rest.chars().all(|c| c == '0' || c == '.') => rest.to_string(),
        _ => text,
    }
}

const SUPERSCRIPT_DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];

fn superscript(power: i32) -> String {
    power
        .to_string()
        .chars()
        .map(|d| SUPERSCRIPT_DIGITS[d.to_digit(10).expect("a positive power") as usize])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rows_lengths_share_the_largests_decimal_places() {
        let row = row(&[Some(345.27), Some(12.371), None], Unit::Length);
        assert_eq!(row, [Some("345.3".into()), Some("12.4".into()), None]);
        let row = super::row(&[Some(-1.5), Some(0.25)], Unit::Length);
        assert_eq!(row, [Some("\u{2212}1.500".into()), Some("0.250".into())]);
        let tiny = super::row(&[Some(345.27), Some(0.043), Some(0.0)], Unit::Length);
        let tiny: Vec<String> = tiny.into_iter().map(Option::unwrap).collect();
        assert_eq!(tiny, ["345.3", "0.04300", "0.0"], "not \"0.0\" for 0.043");
        let ratios = super::row(&[Some(0.91234), Some(0.5)], Unit::Ratio);
        assert_eq!(ratios, [Some("0.9123".into()), Some("0.5000".into())]);
        let huge = super::row(&[Some(2.842e8), Some(5.0)], Unit::Volume);
        assert_eq!(
            huge[1].as_deref(),
            Some("5.000"),
            "past a million, each as number() writes it"
        );
    }

    #[test]
    fn percentages_keep_a_decimal_only_while_small() {
        assert_eq!(percent(0.0432), "4.3\u{a0}%");
        assert_eq!(percent(0.2345), "23\u{a0}%");
        assert_eq!(percent(1.0), "100\u{a0}%");
        assert_eq!(percent(f64::NAN), MISSING);
    }
    use ab_glyph::{Font, FontRef};

    #[test]
    fn counts_group_their_digits_from_ten_thousand() {
        let nbsp = |t: &str| t.replace(' ', "\u{a0}");
        assert_eq!(count(0), "0");
        assert_eq!(count(9999), "9999");
        assert_eq!(count(10_000), nbsp("10 000"));
        assert_eq!(count(168_488), nbsp("168 488"));
        assert_eq!(count(157_738_152), nbsp("157 738 152"));
    }

    #[test]
    fn a_length_reads_back_as_the_number_it_shows() {
        for v in [
            0.0,
            0.001_234_5,
            0.5,
            14.504,
            -3.2,
            999.96,
            12_345.6,
            284_163_000.0,
            -2.842e8,
        ] {
            let shown = number(v, Unit::Length);
            let typed = parse(&shown).unwrap_or_else(|| panic!("{shown} did not parse"));
            assert_eq!(number(typed, Unit::Length), shown, "{v}");
            assert!(
                (typed - v).abs() <= 5e-4 * v.abs(),
                "{v} read back as {typed}"
            );
        }
        assert_eq!(parse(" 14.5 "), Some(14.5));
        assert_eq!(parse("−3"), Some(-3.0));
        assert_eq!(parse("2.842e8"), Some(2.842e8));
        for junk in ["", "abc", "2 × 10", "1 × 10x", "inf", "NaN"] {
            assert_eq!(parse(junk), None, "{junk:?}");
        }
    }

    #[test]
    fn lengths_areas_and_volumes_keep_four_significant_figures() {
        let length = |v| quantity(Some(v), Measure::new(Unit::Length, "µm"));
        assert_eq!(length(12.118_034), "12.12 µm");
        assert_eq!(length(130.0), "130.0 µm");
        assert_eq!(length(1.021_5), "1.022 µm");
        assert_eq!(length(0.038_1), "0.03810 µm");
        assert_eq!(length(-4989.1), "−4989 µm");
        assert_eq!(length(12_345.6), "12346 µm");
        assert_eq!(length(0.000_123_46), "0.0001235 µm");
        assert_eq!(length(0.0), "0 µm");
        assert_eq!(length(-0.0), "0 µm");
    }

    #[test]
    fn rounding_up_to_the_next_power_of_ten_keeps_four_figures() {
        let n = |v| number(v, Unit::Length);
        assert_eq!(n(9.999_96), "10.00");
        assert_eq!(n(9_999.6), "10000");
        assert_eq!(n(0.000_999_96), "0.001000");
        assert_eq!(n(999_999.9), "1.000 × 10⁶");
        assert_eq!(n(9.999_6e7), "1.000 × 10⁸");
    }

    #[test]
    fn large_values_read_as_powers_of_ten_with_superscript_units() {
        assert_eq!(
            quantity(Some(2.842e8), Measure::new(Unit::Volume, "µm")),
            "2.842 × 10⁸ µm³"
        );
        assert_eq!(
            quantity(Some(1.391e7), Measure::new(Unit::Area, "µm")),
            "1.391 × 10⁷ µm²"
        );
        assert_eq!(
            quantity(Some(-1.5e12), Measure::new(Unit::Length, "nm")),
            "−1.500 × 10¹² nm"
        );
        assert_eq!(
            quantity(Some(0.284), Measure::new(Unit::Volume, "mm")),
            "0.2840 mm³"
        );
    }

    #[test]
    fn angles_use_the_degree_sign_and_two_decimals() {
        assert_eq!(
            quantity(Some(1.058_2), Measure::new(Unit::Degrees, "µm")),
            "1.06°"
        );
        assert_eq!(
            quantity(Some(0.089_7), Measure::new(Unit::Degrees, "µm")),
            "0.09°"
        );
        assert_eq!(
            quantity(Some(-0.001), Measure::new(Unit::Degrees, "µm")),
            "0.00°"
        );
    }

    #[test]
    fn ratios_keep_four_decimals_on_both_sides_of_one() {
        assert_eq!(
            quantity(Some(0.999_5), Measure::new(Unit::Ratio, "µm")),
            "0.9995"
        );
        assert_eq!(
            quantity(Some(1.000_5), Measure::new(Unit::Ratio, "µm")),
            "1.0005"
        );
        assert_eq!(
            quantity(Some(0.72), Measure::new(Unit::Ratio, "µm")),
            "0.7200"
        );
        assert_eq!(scale_factor(1.041_5), "×1.0415");
        assert_eq!(scale_factor(1.15), "×1.1500");
    }

    #[test]
    fn missing_values_yes_no_and_empty_units() {
        assert_eq!(quantity(None, Measure::new(Unit::Volume, "µm")), "n/a");
        assert_eq!(
            quantity(Some(f64::NAN), Measure::new(Unit::Length, "µm")),
            "n/a"
        );
        assert_eq!(quantity(Some(1.0), Measure::new(Unit::Bool, "µm")), "yes");
        assert_eq!(quantity(Some(0.0), Measure::new(Unit::Bool, "µm")), "no");
        assert_eq!(quantity(Some(2.5), Measure::new(Unit::Length, "")), "2.500");
        assert_eq!(
            quantity(Some(2.5e9), Measure::new(Unit::Volume, "")),
            "2.500 × 10⁹"
        );
    }

    #[test]
    fn the_figure_font_draws_every_character() {
        let font = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT).unwrap();
        let mut text = String::new();
        for unit in [
            Unit::Length,
            Unit::Area,
            Unit::Volume,
            Unit::Degrees,
            Unit::Ratio,
        ] {
            for power in -12..=15 {
                for v in [1.234_5 * 10f64.powi(power), -9.876 * 10f64.powi(power)] {
                    text.push_str(&quantity(Some(v), Measure::new(unit, "µm")));
                }
            }
        }
        text.push_str(&scale_factor(0.871_2));
        let missing: Vec<char> = text
            .chars()
            .filter(|c| !c.is_whitespace() && font.glyph_id(*c).0 == 0)
            .collect();
        assert!(missing.is_empty(), "no glyph for {missing:?}");
    }
}
