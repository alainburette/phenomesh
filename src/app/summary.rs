use super::names::SurfaceNames;
use super::notation::{self, Measure};
use crate::align::FitKind;
use crate::metrics::{MetricRow, Unit};

pub const NOTE: &str = "Read from the table below: the volumes and mean wall thicknesses under \
     Objects, and ASSD and Hausdorff for the fit chosen on the left. Percentages are rounded to \
     the nearest whole percent.";

pub fn sentences(
    rows: &[MetricRow],
    fit: FitKind,
    names: &SurfaceNames,
    units: &str,
) -> Vec<String> {
    let value = |name: &str| {
        rows.iter()
            .find(|r| r.name == name)
            .and_then(|r| r.values[fit])
            .filter(|v| v.is_finite())
    };
    let length = |name: &str| {
        let row = rows.iter().find(|r| r.name == name)?;
        let column = FitKind::ALL.iter().position(|&k| k == fit)?;
        let values = FitKind::ALL.map(|k| row.values[k]);
        let text = notation::cell_as_row_writes(&values, column, Unit::Length)?;
        Some(notation::with_unit(text, Measure::new(Unit::Length, units)))
    };
    let mut out = Vec::new();

    let closed = |key| value(key) == Some(1.0);
    match (closed("s1_closed"), closed("s2_closed")) {
        (true, true) => {
            if let Some(pct) = percent(value("s2_volume"), value("s1_volume")) {
                out.push(
                    names.fill(&compare(pct, "{2} is about the same size as {1}", |p| {
                        let way = if p < 0 { "smaller" } else { "larger" };
                        format!("{{2}} is {}\u{a0}% {way} than {{1}} by volume", p.abs())
                    })),
                );
            }
        }
        (s1, s2) => {
            let open: Vec<&str> = [
                (s1, names.of(super::Role::Wt)),
                (s2, names.of(super::Role::Ko)),
            ]
            .into_iter()
            .filter(|(closed, _)| !closed)
            .map(|(_, name)| name)
            .collect();
            let verb = if open.len() == 1 { "is" } else { "are" };
            out.push(format!(
                "Volumes are not compared: {} {verb} not closed.",
                open.join(" and ")
            ));
        }
    }

    if let (Some(mean), Some(max)) = (length("assd"), length("hausdorff")) {
        let lead = match fit {
            FitKind::Rigid => "After the Rigid fit".to_string(),
            FitKind::Scaled => match value("fit_scale") {
                Some(s) => format!(
                    "After the Scaled fit (×{})",
                    notation::number(s, Unit::Ratio)
                ),
                None => "After the Scaled fit".to_string(),
            },
            FitKind::AsExported => "As exported".to_string(),
        };
        out.push(format!(
            "{lead}, the surfaces lie {mean} apart on average and {max} at most."
        ));
    }

    let thickness = |key| value(key).filter(|t| *t > 0.0);
    if let Some(pct) = percent(
        thickness("s2_thickness_mean"),
        thickness("s1_thickness_mean"),
    ) {
        out.push(names.fill(&compare(
            pct,
            "{2}'s wall is about as thick as {1}'s",
            |p| {
                let way = if p < 0 { "thinner" } else { "thicker" };
                format!(
                    "{{2}}'s wall is {}\u{a0}% {way} than {{1}}'s on average",
                    p.abs()
                )
            },
        )));
    }
    out
}

fn percent(a: Option<f64>, b: Option<f64>) -> Option<i64> {
    let (a, b) = (a?, b?);
    (b > 0.0 && a > 0.0).then(|| ((a / b - 1.0) * 100.0).round() as i64)
}

fn compare(pct: i64, same: &str, differs: impl Fn(i64) -> String) -> String {
    let text = if pct == 0 {
        same.to_string()
    } else {
        differs(pct)
    };
    format!("{text}.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::PerFit;

    fn row(name: &'static str, v: f64, unit: Unit) -> MetricRow {
        MetricRow {
            name,
            values: PerFit::from_fn(|_| Some(v)),
            unit,
        }
    }

    fn pair(s2_volume: f64, s2_thickness: f64, s2_closed: f64) -> Vec<MetricRow> {
        vec![
            row("assd", 105.2, Unit::Length),
            row("hausdorff", 458.2, Unit::Length),
            row("fit_scale", 1.0609, Unit::Ratio),
            row("s1_volume", 5.738e9, Unit::Volume),
            row("s1_thickness_mean", 753.0, Unit::Length),
            row("s1_closed", 1.0, Unit::Bool),
            row("s2_volume", s2_volume, Unit::Volume),
            row("s2_thickness_mean", s2_thickness, Unit::Length),
            row("s2_closed", s2_closed, Unit::Bool),
        ]
    }

    #[test]
    fn the_ca_pair_reads_as_three_sentences() {
        let names = SurfaceNames::new("Control", "Mutant");
        let text = sentences(&pair(4.361e9, 634.9, 1.0), FitKind::Rigid, &names, "µm");
        assert_eq!(
            text,
            [
                "Mutant is 24\u{a0}% smaller than Control by volume.",
                "After the Rigid fit, the surfaces lie 105.2 µm apart on average and 458.2 µm \
                 at most.",
                "Mutant's wall is 16\u{a0}% thinner than Control's on average.",
            ]
        );
    }

    #[test]
    fn a_length_reads_as_its_row_of_the_comparison_table_does() {
        let per_fit = |name, values: [f64; 3]| MetricRow {
            name,
            values: PerFit::from(values.map(Some)),
            unit: Unit::Length,
        };
        let rows = vec![
            per_fit("assd", [83.82, 3.154, 84.26]),
            per_fit("hausdorff", [345.3, 39.20, 329.1]),
        ];
        let table = notation::row(&[Some(345.3), Some(39.20), Some(329.1)], Unit::Length);
        assert_eq!(table[1].as_deref(), Some("39.2"));
        let text = sentences(&rows, FitKind::Scaled, &SurfaceNames::default(), "µm");
        assert!(
            text.iter()
                .any(|t| t.ends_with("lie 3.15 µm apart on average and 39.2 µm at most.")),
            "{text:?}"
        );
    }

    #[test]
    fn the_fit_is_named_and_small_differences_read_as_the_same() {
        let names = SurfaceNames::default();
        let text = sentences(&pair(5.76e9, 800.0, 1.0), FitKind::Scaled, &names, "µm");
        assert_eq!(text[0], "Surface 2 is about the same size as Surface 1.");
        assert!(
            text[1].starts_with("After the Scaled fit (×1.0609), "),
            "{}",
            text[1]
        );
        assert_eq!(
            text[2],
            "Surface 2's wall is 6\u{a0}% thicker than Surface 1's on average."
        );
        let exported = sentences(&pair(5.76e9, 800.0, 1.0), FitKind::AsExported, &names, "");
        assert!(exported[1].starts_with("As exported, the surfaces lie 105.2 apart"));
    }

    #[test]
    fn an_open_surface_says_why_volumes_are_left_out_and_missing_numbers_drop_a_sentence() {
        let names = SurfaceNames::new("Control", "Mutant");
        let mut rows = pair(4.361e9, 634.9, 0.0);
        rows.retain(|r| r.name != "hausdorff");
        let text = sentences(&rows, FitKind::Rigid, &names, "µm");
        assert_eq!(
            text,
            [
                "Volumes are not compared: Mutant is not closed.",
                "Mutant's wall is 16\u{a0}% thinner than Control's on average.",
            ]
        );
    }
}
