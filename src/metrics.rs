use crate::align::{FitKind, PerFit};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Length,
    Area,
    Volume,
    Degrees,
    Ratio,
    Bool,
}

impl Unit {
    pub fn render(&self, label: &str) -> String {
        match self {
            Unit::Length => label.to_string(),
            Unit::Area => format!("{label}^2"),
            Unit::Volume => format!("{label}^3"),
            Unit::Degrees => "deg".to_string(),
            Unit::Ratio | Unit::Bool => String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MetricRow {
    pub name: &'static str,
    pub values: PerFit<Option<f64>>,
    pub unit: Unit,
}

#[derive(Clone, Debug)]
pub struct CsvHeader {
    pub version: &'static str,
    pub timestamp_utc: String,
    pub names: [String; 2],
    pub wt_path: String,
    pub ko_path: String,
    pub active_fit: FitKind,
    pub nudged: PerFit<bool>,
    pub unavailable: PerFit<Option<String>>,
    pub wt_scene: Option<String>,
    pub ko_scene: Option<String>,
    pub voxel: f32,
    pub units: String,
}

pub fn csv_field(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\"")).into()
    } else {
        s.into()
    }
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

pub fn iso8601_utc(t: SystemTime) -> String {
    let secs: i64 = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

pub fn to_csv(rows: &[MetricRow], h: &CsvHeader) -> String {
    let cell = |v: Option<f64>| v.map_or_else(String::new, |v| v.to_string());
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    let units = one_line(&h.units);
    let mut out = format!(
        "# phenomesh {}\n# date: {}\n\
         # s1 name: {}\n# s1 file: {}\n# s2 name: {}\n# s2 file: {}\n\
         # s2 is aligned onto s1\n",
        h.version,
        one_line(&h.timestamp_utc),
        one_line(&h.names[0]),
        one_line(&h.wt_path),
        one_line(&h.names[1]),
        one_line(&h.ko_path),
    );
    for (who, scene) in [("s1", &h.wt_scene), ("s2", &h.ko_scene)] {
        if let Some(scene) = scene {
            out.push_str(&format!("# {who} scene: {}\n", one_line(scene)));
        }
    }
    out.push_str(&format!(
        "# active fit: {}\n# nudge applied: rigid {}, scaled {}, as exported {}\n",
        h.active_fit.label(),
        yes_no(h.nudged[FitKind::Rigid]),
        yes_no(h.nudged[FitKind::Scaled]),
        yes_no(h.nudged[FitKind::AsExported]),
    ));
    for kind in FitKind::ALL {
        if let Some(reason) = &h.unavailable[kind] {
            out.push_str(&format!(
                "# {}: not available: {}\n",
                kind.label().to_lowercase(),
                one_line(reason)
            ));
        }
    }
    let rays = crate::thickness::RAYS;
    let cone = crate::thickness::CONE_DEG;
    let kept = (100.0 * (1.0 - crate::align::SCALED_TRIM)).round();
    out.push_str(&format!(
        "# grid voxel size: {} {units}\n\
         # thickness method: inward-ray median, {rays} rays, {cone}° cone, samples projected \
         onto the inward normal\n\
         # units: {units}\n\
         # rigid fit: ICP on all pairs (untrimmed); scaled fit: ICP on best {kept} % of pairs\n\
         # as exported: identity pose, no ICP (icp_rms empty)\n\
         # icp_rms: residual of the automatic fit, before any nudge; rigid = all pairs, \
         scaled = best {kept} % of pairs\n\
         metric,{},{},{},units\n",
        h.voxel,
        FitKind::Rigid.csv_name(),
        FitKind::Scaled.csv_name(),
        FitKind::AsExported.csv_name(),
    ));
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{}\n",
            csv_field(r.name),
            cell(r.values[FitKind::Rigid]),
            cell(r.values[FitKind::Scaled]),
            cell(r.values[FitKind::AsExported]),
            csv_field(&r.unit.render(&h.units))
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn header_fixture() -> CsvHeader {
        CsvHeader {
            version: "0.1.0",
            timestamp_utc: "2026-10-22T14:03:00Z".into(),
            names: ["Control".into(), "Mutant".into()],
            wt_path: "/data/wt.stl".into(),
            ko_path: "/data/ko.stl".into(),
            active_fit: FitKind::Rigid,
            nudged: PerFit::default(),
            unavailable: PerFit::default(),
            wt_scene: None,
            ko_scene: None,
            voxel: 5.1,
            units: "µm".into(),
        }
    }

    const THICKNESS_LINE: &str = "# thickness method: inward-ray median, 9 rays, 20° cone, \
                                  samples projected onto the inward normal";

    #[test]
    fn csv_has_header_comments_and_rows() {
        let csv = to_csv(
            &[MetricRow {
                name: "dice",
                values: [Some(0.5), Some(0.75), None].into(),
                unit: Unit::Ratio,
            }],
            &header_fixture(),
        );
        assert!(csv.starts_with("# phenomesh "));
        assert!(csv.contains("# active fit: Rigid\n"));
        assert!(csv.contains("# grid voxel size: 5.1 µm\n"));
        assert!(csv.contains(&format!("{THICKNESS_LINE}\n")));
        assert!(csv.contains("\nmetric,rigid,scaled,as_exported,units\ndice,0.5,0.75,,\n"));
    }

    #[test]
    fn csv_header_lines_are_in_order() {
        let csv = to_csv(&[], &header_fixture());
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(
            &lines[..15],
            &[
                "# phenomesh 0.1.0",
                "# date: 2026-10-22T14:03:00Z",
                "# s1 name: Control",
                "# s1 file: /data/wt.stl",
                "# s2 name: Mutant",
                "# s2 file: /data/ko.stl",
                "# s2 is aligned onto s1",
                "# active fit: Rigid",
                "# nudge applied: rigid no, scaled no, as exported no",
                "# grid voxel size: 5.1 µm",
                THICKNESS_LINE,
                "# units: µm",
                "# rigid fit: ICP on all pairs (untrimmed); scaled fit: ICP on best 90 % of pairs",
                "# as exported: identity pose, no ICP (icp_rms empty)",
                "# icp_rms: residual of the automatic fit, before any nudge; \
                 rigid = all pairs, scaled = best 90 % of pairs",
            ]
        );
        assert_eq!(lines[15], "metric,rigid,scaled,as_exported,units");
    }

    #[test]
    fn nudge_line_names_each_fit() {
        for (nudged, line) in [
            (
                [true, false, false],
                "# nudge applied: rigid yes, scaled no, as exported no\n",
            ),
            (
                [false, true, false],
                "# nudge applied: rigid no, scaled yes, as exported no\n",
            ),
            (
                [true, true, true],
                "# nudge applied: rigid yes, scaled yes, as exported yes\n",
            ),
        ] {
            let mut h = header_fixture();
            h.nudged = nudged.into();
            let csv = to_csv(&[], &h);
            assert!(csv.contains(line), "{nudged:?}: {csv}");
        }
    }

    #[test]
    fn fields_with_commas_quotes_or_newlines_are_quoted() {
        assert_eq!(csv_field("µm"), "µm");
        assert_eq!(csv_field("µm, scaled"), "\"µm, scaled\"");
        assert_eq!(csv_field("5\" units"), "\"5\"\" units\"");
        assert_eq!(csv_field("a\nb"), "\"a\nb\"");
        assert_eq!(csv_field(""), "");

        let mut h = header_fixture();
        h.units = "a,\"b\"".into();
        let csv = to_csv(
            &[MetricRow {
                name: "assd",
                values: [Some(1.5), Some(2.0), None].into(),
                unit: Unit::Area,
            }],
            &h,
        );
        assert!(csv.contains("\nassd,1.5,2,,\"a,\"\"b\"\"^2\"\n"), "{csv}");
        h.units = "x\ny".into();
        h.wt_path = "/odd\r\npath.stl".into();
        let csv = to_csv(&[], &h);
        assert!(csv
            .lines()
            .take_while(|l| !l.starts_with("metric"))
            .all(|l| l.starts_with('#')));
        assert!(csv.contains("# s1 file: /odd  path.stl\n"), "{csv}");
    }

    #[test]
    fn csv_renders_units_and_missing_values() {
        let row = |name, unit| MetricRow {
            name,
            values: [Some(1.5), None, Some(2.5)].into(),
            unit,
        };
        let mut h = header_fixture();
        h.nudged = [true, true, false].into();
        h.active_fit = FitKind::Scaled;
        let csv = to_csv(
            &[
                row("assd", Unit::Length),
                row("s1_area", Unit::Area),
                row("s1_volume", Unit::Volume),
                row("fit_rotation_deg", Unit::Degrees),
            ],
            &h,
        );
        assert!(csv.contains("# nudge applied: rigid yes, scaled yes, as exported no\n"));
        assert!(
            csv.contains("\nassd,1.5,,2.5,µm\ns1_area,1.5,,2.5,µm^2\ns1_volume,1.5,,2.5,µm^3\n")
        );
        assert!(csv.contains("fit_rotation_deg,1.5,,2.5,deg\n"));
    }

    #[test]
    fn csv_has_three_columns_scene_and_unavailable_lines() {
        let mut h = header_fixture();
        h.unavailable[FitKind::AsExported] = Some("grid would have 3e10 cells".into());
        h.wt_scene = Some("atlas a, nodes 1, sample s".into());
        let csv = to_csv(
            &[MetricRow {
                name: "dice",
                values: [Some(0.5), Some(0.75), None].into(),
                unit: Unit::Ratio,
            }],
            &h,
        );
        assert!(csv.contains("\nmetric,rigid,scaled,as_exported,units\ndice,0.5,0.75,,\n"));
        assert!(csv.contains("# as exported: not available: grid would have 3e10 cells\n"));
        assert!(csv.contains("# s1 scene: atlas a, nodes 1, sample s\n"));
        assert!(!csv.contains("# s2 scene:"));
        assert!(csv.contains("# nudge applied: rigid no, scaled no, as exported no\n"));
        assert!(csv.contains("# s2 file: /data/ko.stl\n# s2 is aligned onto s1\n# s1 scene: atlas a, nodes 1, sample s\n"));
        h.unavailable[FitKind::Rigid] = Some("a\nb".into());
        h.ko_scene = Some("x\ny".into());
        let csv = to_csv(&[], &h);
        assert!(csv
            .lines()
            .take_while(|l| !l.starts_with("metric"))
            .all(|l| l.starts_with('#')));
        assert!(csv.contains("# rigid: not available: a b\n"));
        assert!(csv.contains("# s2 scene: x y\n"));
    }

    #[test]
    fn csv_bytes_are_pinned() {
        let row = |name, unit, values: [Option<f64>; 3]| MetricRow {
            name,
            values: values.into(),
            unit,
        };
        let mut h = header_fixture();
        h.nudged = [false, true, false].into();
        h.unavailable[FitKind::AsExported] = Some("too far apart".into());
        let csv = to_csv(
            &[
                row("assd", Unit::Length, [Some(12.118_034), Some(1e-7), None]),
                row(
                    "volume_ratio_s2_s1",
                    Unit::Ratio,
                    [Some(0.884_7), Some(1.0), None],
                ),
                row("fit_scale", Unit::Ratio, [Some(1.0), Some(1.041_5), None]),
                row(
                    "fit_rotation_deg",
                    Unit::Degrees,
                    [Some(1.058_2), Some(0.0), None],
                ),
                row(
                    "icp_rms",
                    Unit::Length,
                    [Some(18.123_7), Some(0.911_2), None],
                ),
                row("s1_volume", Unit::Volume, [Some(2.842e8); 3]),
                row("s1_area", Unit::Area, [Some(1.391e7); 3]),
                row("s1_centroid_x", Unit::Length, [Some(-4989.1); 3]),
                row("s1_closed", Unit::Bool, [Some(1.0); 3]),
            ],
            &h,
        );
        let expected = "\
# phenomesh 0.1.0
# date: 2026-10-22T14:03:00Z
# s1 name: Control
# s1 file: /data/wt.stl
# s2 name: Mutant
# s2 file: /data/ko.stl
# s2 is aligned onto s1
# active fit: Rigid
# nudge applied: rigid no, scaled yes, as exported no
# as exported: not available: too far apart
# grid voxel size: 5.1 µm
# thickness method: inward-ray median, 9 rays, 20° cone, samples projected onto the inward normal
# units: µm
# rigid fit: ICP on all pairs (untrimmed); scaled fit: ICP on best 90 % of pairs
# as exported: identity pose, no ICP (icp_rms empty)
# icp_rms: residual of the automatic fit, before any nudge; rigid = all pairs, scaled = best 90 % of pairs
metric,rigid,scaled,as_exported,units
assd,12.118034,0.0000001,,µm
volume_ratio_s2_s1,0.8847,1,,
fit_scale,1,1.0415,,
fit_rotation_deg,1.0582,0,,deg
icp_rms,18.1237,0.9112,,µm
s1_volume,284200000,284200000,284200000,µm^3
s1_area,13910000,13910000,13910000,µm^2
s1_centroid_x,-4989.1,-4989.1,-4989.1,µm
s1_closed,1,1,1,
";
        assert_eq!(csv, expected);
    }

    #[test]
    fn unit_render() {
        assert_eq!(Unit::Length.render("µm"), "µm");
        assert_eq!(Unit::Area.render("µm"), "µm^2");
        assert_eq!(Unit::Volume.render("µm"), "µm^3");
        assert_eq!(Unit::Degrees.render("µm"), "deg");
        assert_eq!(Unit::Ratio.render("µm"), "");
        assert_eq!(Unit::Bool.render("µm"), "");
    }

    #[test]
    fn iso8601_known_instants() {
        assert_eq!(iso8601_utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            iso8601_utc(UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00Z"
        );
        assert_eq!(
            iso8601_utc(UNIX_EPOCH + Duration::from_secs(1_792_677_780)),
            "2026-10-22T14:03:00Z"
        );
    }
}
