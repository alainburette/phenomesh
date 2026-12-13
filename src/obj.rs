use crate::mesh::Mesh;
use anyhow::{anyhow, bail, Context, Result};
use glam::Vec3;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct ObjRegion {
    pub name: String,
    pub mesh: Mesh,
}

pub fn display_name(raw: &str) -> String {
    raw.replace('_', " ").trim().to_string()
}

pub fn read_obj(path: &Path) -> Result<Vec<ObjRegion>> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let fallback = path.file_stem().map_or_else(
        || "object".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    parse_obj(&text, &fallback)
        .with_context(|| format!("{} is not a usable OBJ file", path.display()))
}

struct RawRegion {
    name: String,
    tris_in_file_indices: Vec<[u32; 3]>,
}

#[derive(Clone, Copy)]
struct HighestRef {
    index: u32,
    line_no: usize,
}

fn parse_coord(tok: Option<&str>, line_no: usize) -> Result<f32> {
    let tok = tok.ok_or_else(|| anyhow!("line {line_no}: a vertex needs x, y and z"))?;
    let v: f32 = tok
        .parse()
        .map_err(|_| anyhow!("line {line_no}: '{tok}' is not a number"))?;
    if !v.is_finite() {
        bail!("line {line_no}: coordinate '{tok}' is not finite");
    }
    Ok(v)
}

fn parse_ref(tok: &str, seen: usize, line_no: usize) -> Result<u32> {
    let first = tok.split('/').next().unwrap_or("");
    let i: i64 = first
        .parse()
        .map_err(|_| anyhow!("line {line_no}: '{tok}' is not a vertex index"))?;
    let zero_based = match i {
        0 => bail!("line {line_no}: vertex index 0 is not valid (indices start at 1)"),
        i if i > 0 => i - 1,
        i => seen as i64 + i,
    };
    if zero_based < 0 || zero_based > i64::from(u32::MAX) {
        bail!("line {line_no}: vertex index {i} is out of range");
    }
    Ok(zero_based as u32)
}

pub fn parse_obj(text: &str, fallback_name: &str) -> Result<Vec<ObjRegion>> {
    // Some exporters start the file with a UTF-8 byte order mark, which is not whitespace.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let keyword = |line: &str| line.split_whitespace().next().map(str::to_owned);
    let has_objects = text.lines().any(|l| keyword(l).as_deref() == Some("o"));
    let splitter = if has_objects { "o" } else { "g" };

    let mut verts: Vec<Vec3> = Vec::new();
    let mut regions: Vec<RawRegion> = Vec::new();
    let mut highest: Option<HighestRef> = None;

    for (n, line) in text.lines().enumerate() {
        let line_no = n + 1;
        let mut tokens = line.split_whitespace();
        match tokens.next() {
            Some("v") => {
                let x = parse_coord(tokens.next(), line_no)?;
                let y = parse_coord(tokens.next(), line_no)?;
                let z = parse_coord(tokens.next(), line_no)?;
                verts.push(Vec3::new(x, y, z));
            }
            Some(k) if k == splitter => {
                let name = tokens.collect::<Vec<_>>().join(" ");
                let name = if name.is_empty() {
                    fallback_name.to_string()
                } else {
                    name
                };
                regions.push(RawRegion {
                    name,
                    tris_in_file_indices: Vec::new(),
                });
            }
            Some("f") => {
                let refs = tokens
                    .map(|t| parse_ref(t, verts.len(), line_no))
                    .collect::<Result<Vec<u32>>>()?;
                if refs.len() < 3 {
                    bail!("line {line_no}: a face needs at least 3 vertices");
                }
                if let Some(&index) = refs.iter().max() {
                    if highest.is_none_or(|h| index > h.index) {
                        highest = Some(HighestRef { index, line_no });
                    }
                }
                if regions.is_empty() {
                    regions.push(RawRegion {
                        name: fallback_name.to_string(),
                        tris_in_file_indices: Vec::new(),
                    });
                }
                let region = regions.last_mut().expect("a region was just ensured");
                for k in 1..refs.len() - 1 {
                    region
                        .tris_in_file_indices
                        .push([refs[0], refs[k], refs[k + 1]]);
                }
            }
            _ => {}
        }
    }

    if let Some(HighestRef { index, line_no }) = highest {
        if index as usize >= verts.len() {
            bail!(
                "line {line_no}: vertex index {} is out of range (the file has {} vertices)",
                index + 1,
                verts.len()
            );
        }
    }

    let out: Vec<ObjRegion> = regions
        .into_iter()
        .filter_map(|r| {
            let soup: Vec<[Vec3; 3]> = r
                .tris_in_file_indices
                .iter()
                .map(|t| t.map(|i| verts[i as usize]))
                .collect();
            let mesh = Mesh::from_soup(&soup);
            (!mesh.is_empty()).then_some(ObjRegion { name: r.name, mesh })
        })
        .collect();
    if out.is_empty() {
        bail!("the OBJ file contains no faces");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::example_obj;

    #[test]
    fn two_objects_stay_separate_and_renumbered() {
        let t = "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\no a_b\nf 1 2 3\no c\nf 1 2 4\nf 2 3 4\n";
        let r = parse_obj(t, "file").unwrap();
        assert_eq!(
            r.iter()
                .map(|x| (
                    x.name.as_str(),
                    x.mesh.positions.len(),
                    x.mesh.triangles.len()
                ))
                .collect::<Vec<_>>(),
            vec![("a_b", 3, 1), ("c", 4, 2)]
        );
    }

    #[test]
    fn a_leading_bom_is_ignored() {
        let t = "\u{feff}o named\nv 1 2 3\nv 4 5 6\nv 7 8 9\nf 1 2 3\n";
        let r = parse_obj(t, "file").unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].name, "named");
        assert_eq!(r[0].mesh.positions[0], Vec3::new(1.0, 2.0, 3.0));
        let t = "\u{feff}v 1 2 3\nv 4 5 6\nv 7 8 9\nf 1 2 3\n";
        let r = parse_obj(t, "file").unwrap();
        assert_eq!(r[0].mesh.positions[0], Vec3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn quads_are_fanned_and_slash_and_negative_indices_work() {
        let r = parse_obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1/1/1 2//2 3/3 -1\n",
            "q",
        )
        .unwrap();
        assert_eq!(
            (r.len(), r[0].name.as_str(), r[0].mesh.triangles.len()),
            (1, "q", 2)
        );
    }

    #[test]
    fn a_file_without_objects_or_groups_is_named_by_its_stem() {
        let dir = crate::test_support::TempDir::new("obj-stem");
        let path = dir.join("left_lobe.obj");
        std::fs::write(&path, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let r = read_obj(&path).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].name, "left_lobe");
    }

    #[test]
    fn groups_count_only_without_objects() {
        let v = "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\n";
        let g = format!("{v}g x\nf 1 2 3\ng y\nf 1 2 4\n");
        let r = parse_obj(&g, "f").unwrap();
        assert_eq!(
            r.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(),
            vec!["x", "y"]
        );
        let o = format!("{v}o whole\ng x\nf 1 2 3\ng y\nf 1 2 4\n");
        let r = parse_obj(&o, "f").unwrap();
        assert_eq!(
            r.iter()
                .map(|x| (x.name.as_str(), x.mesh.triangles.len()))
                .collect::<Vec<_>>(),
            vec![("whole", 2)]
        );
    }

    #[test]
    fn regions_without_faces_are_dropped_and_extras_ignored() {
        let t = "# c\nmtllib m.mtl\nv 0 0 0 1\nv 1 0 0\nv 0 1 0\nvn 0 0 1\nvt 0 0\no empty\no real\nusemtl m\ns off\nf 1//1 2//1 3//1\n";
        let r = parse_obj(t, "f").unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].name, "real");
    }

    #[test]
    fn bad_obj_inputs_are_errors() {
        for bad in [
            "",
            "v 0 0 0\n",
            "v 0 0 x\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 2 3\n",
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 9\n",
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 -9\n",
            "v 0 0 0\nv 1 0 0\nf 1 2\n",
            "v NaN 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
            "v inf 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
            "v 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 q\n",
        ] {
            assert!(parse_obj(bad, "x").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn display_names_turn_underscores_into_spaces() {
        assert_eq!(
            display_name("fiber_tracts_—_fiber_tracts"),
            "fiber tracts — fiber tracts"
        );
        assert_eq!(display_name("  _a_ "), "a");
    }

    fn regions_in_text(text: &str) -> Vec<(String, usize)> {
        let keyword = |l: &str| l.split_whitespace().next().map(str::to_owned);
        let splitter = if text.lines().any(|l| keyword(l).as_deref() == Some("o")) {
            "o"
        } else {
            "g"
        };
        let mut regions: Vec<(String, usize)> = Vec::new();
        for line in text.lines() {
            let mut tokens = line.split_whitespace();
            match tokens.next() {
                Some(k) if k == splitter => regions.push((tokens.collect::<Vec<_>>().join(" "), 0)),
                Some("f") => {
                    if regions.is_empty() {
                        regions.push((String::new(), 0));
                    }
                    regions.last_mut().unwrap().1 += tokens.count().saturating_sub(2);
                }
                _ => {}
            }
        }
        regions.retain(|r| r.1 > 0);
        regions
    }

    #[test]
    #[ignore = "needs the example OBJ; run scripts/run-example-tests.sh"]
    fn example_obj_regions_match_its_own_f_lines() {
        let p = example_obj().expect("example OBJ not found");
        let r = read_obj(&p).unwrap();
        assert!(!r.is_empty(), "the regions parse");
        let text = std::fs::read_to_string(&p).unwrap();
        let expected = regions_in_text(&text);
        assert_eq!(
            r.iter()
                .map(|x| (x.name.clone(), x.mesh.triangles.len()))
                .collect::<Vec<_>>(),
            expected
        );
        assert!(r.iter().all(|x| !x.mesh.positions.is_empty()));
    }
}
