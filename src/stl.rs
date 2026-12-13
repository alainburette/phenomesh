use crate::mesh::Mesh;
use anyhow::{anyhow, bail, Context, Result};
use glam::Vec3;
use std::path::Path;

const HEADER_LEN: usize = 80;
const BINARY_PREFIX: usize = HEADER_LEN + 4;
const BINARY_RECORD: usize = 50;

pub fn read_stl(path: &Path) -> Result<Mesh> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    parse_stl(&bytes).with_context(|| format!("{} is not a usable STL file", path.display()))
}

/// Parses STL bytes. A file is binary exactly when its length matches the
/// triangle count in its header; anything else is parsed as ASCII. (Some
/// binary files start their header with "solid", so the text is not a signal.)
pub fn parse_stl(bytes: &[u8]) -> Result<Mesh> {
    let soup = if is_binary(bytes) {
        parse_binary(bytes)?
    } else {
        parse_ascii(bytes)?
    };
    let mesh = Mesh::from_soup(&soup);
    if mesh.is_empty() {
        bail!("no non-degenerate triangles");
    }
    Ok(mesh)
}

fn is_binary(bytes: &[u8]) -> bool {
    if bytes.len() < BINARY_PREFIX {
        return false;
    }
    let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
    bytes.len() == BINARY_PREFIX + BINARY_RECORD * count
}

fn check_finite(p: Vec3) -> Result<Vec3> {
    if p.is_finite() {
        Ok(p)
    } else {
        bail!("vertex has a non-finite coordinate")
    }
}

fn parse_binary(bytes: &[u8]) -> Result<Vec<[Vec3; 3]>> {
    let float = |record: &[u8], at: usize| {
        f32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]])
    };
    bytes[BINARY_PREFIX..]
        .chunks_exact(BINARY_RECORD)
        .map(|record| {
            let vertex = |k: usize| {
                let at = 12 + 12 * k;
                check_finite(Vec3::new(
                    float(record, at),
                    float(record, at + 4),
                    float(record, at + 8),
                ))
            };
            Ok([vertex(0)?, vertex(1)?, vertex(2)?])
        })
        .collect()
}

fn parse_ascii(bytes: &[u8]) -> Result<Vec<[Vec3; 3]>> {
    let text = String::from_utf8_lossy(bytes);
    let mut tokens = text.lines().enumerate().flat_map(|(i, line)| {
        line.split_ascii_whitespace()
            .map(move |token| (i + 1, token))
    });
    let mut soup = Vec::new();
    let mut open_facet: Option<Vec<Vec3>> = None;
    let mut last_line = 1;

    fn close(
        open_facet: &mut Option<Vec<Vec3>>,
        soup: &mut Vec<[Vec3; 3]>,
        line: usize,
    ) -> Result<()> {
        if let Some(vertices) = open_facet.take() {
            let tri: [Vec3; 3] = vertices.try_into().map_err(|v: Vec<Vec3>| {
                anyhow!(
                    "line {line}: the facet ending here has {} vertices, expected 3",
                    v.len()
                )
            })?;
            soup.push(tri);
        }
        Ok(())
    }

    while let Some((line, token)) = tokens.next() {
        last_line = line;
        if token.eq_ignore_ascii_case("facet") {
            close(&mut open_facet, &mut soup, line)?;
            open_facet = Some(Vec::with_capacity(3));
        } else if token.eq_ignore_ascii_case("endfacet") {
            close(&mut open_facet, &mut soup, line)?;
        } else if token.eq_ignore_ascii_case("vertex") {
            let mut coord = || -> Result<f32> {
                let (at, word) = tokens
                    .next()
                    .ok_or_else(|| anyhow!("line {line}: vertex is cut short"))?;
                word.parse::<f32>()
                    .map_err(|_| anyhow!("line {at}: vertex coordinate {word:?} is not a number"))
            };
            let p = check_finite(Vec3::new(coord()?, coord()?, coord()?))
                .map_err(|e| anyhow!("line {line}: {e}"))?;
            open_facet
                .as_mut()
                .ok_or_else(|| anyhow!("line {line}: vertex outside a facet"))?
                .push(p);
        }
    }
    close(&mut open_facet, &mut soup, last_line)?;
    Ok(soup)
}

pub fn write_stl_binary(path: &Path, mesh: &Mesh) -> Result<()> {
    let count = u32::try_from(mesh.triangles.len()).context("too many triangles for STL")?;
    let mut out = Vec::with_capacity(BINARY_PREFIX + BINARY_RECORD * mesh.triangles.len());
    out.extend_from_slice(&[0u8; HEADER_LEN]);
    out.extend_from_slice(&count.to_le_bytes());
    for (f, tri) in mesh.triangles.iter().enumerate() {
        for c in mesh.face_normal(f).to_array() {
            out.extend_from_slice(&c.to_le_bytes());
        }
        for &i in tri {
            for c in mesh.positions[i as usize].to_array() {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out.extend_from_slice(&[0u8; 2]);
    }
    std::fs::write(path, out).with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{cube, example_stl};
    use std::fmt::Write;

    struct TempFile(std::path::PathBuf);

    impl TempFile {
        fn new(test: &str) -> TempFile {
            TempFile(
                std::env::temp_dir().join(format!("phenomesh_{}_{test}.stl", std::process::id())),
            )
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn cube_binary(test: &str, header: &[u8]) -> Vec<u8> {
        let file = TempFile::new(test);
        write_stl_binary(&file.0, &cube(Vec3::ZERO, 1.0)).unwrap();
        let mut bytes = std::fs::read(&file.0).unwrap();
        bytes[..header.len()].copy_from_slice(header);
        bytes
    }

    #[test]
    fn ascii_and_binary_parse_to_the_same_mesh() {
        let c = cube(Vec3::new(0.5, -1.25, 3.0), 2.0);
        let file = TempFile::new("ascii_and_binary");
        write_stl_binary(&file.0, &c).unwrap();
        let from_binary = read_stl(&file.0).unwrap();

        let mut text = String::from("solid cube\n");
        for (f, tri) in c.triangles.iter().enumerate() {
            let n = c.face_normal(f);
            writeln!(text, " facet normal {} {} {}", n.x, n.y, n.z).unwrap();
            text.push_str("  outer loop\n");
            for &i in tri {
                let p = c.positions[i as usize];
                writeln!(text, "   vertex {} {} {}", p.x, p.y, p.z).unwrap();
            }
            text.push_str("  endloop\n endfacet\n");
        }
        text.push_str("endsolid cube\n");
        let from_ascii = parse_stl(text.as_bytes()).unwrap();

        assert_eq!(from_binary.triangles.len(), 12);
        assert_eq!(from_binary.positions.len(), 8);
        assert_eq!(from_ascii.positions, from_binary.positions);
        assert_eq!(from_ascii.triangles, from_binary.triangles);
        assert!((from_ascii.signed_volume() - 8.0).abs() < 1e-9);
    }

    #[test]
    fn an_ascii_error_names_the_line_it_is_on() {
        let error = |text: &str| format!("{:#}", parse_stl(text.as_bytes()).unwrap_err());
        let bad_number =
            "solid x\n facet normal 0 0 1\n  outer loop\n   vertex 0 0 abc\n   vertex 1 0 0\n";
        assert!(
            error(bad_number).contains("line 4: vertex coordinate \"abc\" is not a number"),
            "{}",
            error(bad_number)
        );
        let two_vertices = "solid x\n facet normal 0 0 1\n  outer loop\n   vertex 0 0 0\n   \
                            vertex 1 0 0\n  endloop\n endfacet\nendsolid x\n";
        assert!(
            error(two_vertices).contains("line 7: the facet ending here has 2 vertices"),
            "{}",
            error(two_vertices)
        );
    }

    #[test]
    fn binary_whose_header_starts_with_solid_is_still_binary() {
        let bytes = cube_binary("header_solid", b"solid looks like ascii");
        assert_eq!(parse_stl(&bytes).unwrap().triangles.len(), 12);
    }

    #[test]
    fn bad_inputs_are_errors_not_panics() {
        let mut truncated = cube_binary("bad_truncated", b"");
        truncated.truncate(truncated.len() - 7);
        let mut nan = cube_binary("bad_nan", b"");
        nan[BINARY_PREFIX + 12..BINARY_PREFIX + 16].copy_from_slice(&f32::NAN.to_le_bytes());

        let bad: [&[u8]; 7] = [
            &b""[..],
            b"solid x\n facet normal 0 0 1\n outer loop\n vertex 0 0 abc\n",
            &[0u8; 90][..],
            b"solid x\n facet normal 0 0 1\n outer loop\n vertex NaN 0 0\n vertex 1 0 0\n vertex 0 1 0\n endloop\n endfacet\nendsolid\n",
            b"solid x\n facet normal 0 0 1\n outer loop\n vertex 0 0 0\n vertex 1 0 0\n endloop\n endfacet\nendsolid\n",
            &truncated,
            &nan,
        ];
        for (k, input) in bad.iter().enumerate() {
            assert!(parse_stl(input).is_err(), "bad input {k} was accepted");
        }
        assert!(read_stl(Path::new("/nonexistent/phenomesh.stl")).is_err());
    }

    #[test]
    #[ignore = "needs the example STL; run scripts/run-example-tests.sh"]
    fn example_stl_loads() {
        let p = example_stl().expect("example STL not found");
        let start = std::time::Instant::now();
        let m = read_stl(&p).unwrap();
        let elapsed = start.elapsed();
        assert_eq!((m.triangles.len(), m.positions.len()), (168_488, 83_302));
        assert!((m.signed_volume() / 2.842e8 - 1.0).abs() < 1e-3);
        assert!((m.area() / 1.391e7 - 1.0).abs() < 1e-3);
        assert!(
            elapsed.as_secs_f64() < 2.0,
            "read_stl took {elapsed:?}, expected < 2 s"
        );
    }
}
