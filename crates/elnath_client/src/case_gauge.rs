//! An inspection card that sorts upright cases with two openings. Test only:
//! the game ships none of it. The sizes are whole millimetres taken from the
//! shop's shelf stock, and the card is drawn at one pixel per millimetre.
use std::fmt::Write;

/// Short, medium and tall, as `facade::room` stocks them.
const STOCK_MM: [i32; 3] = [90, 140, 190];
const FACE_MM: i32 = 90;
const LINTELS_MM: [i32; 2] = [115, 165];
const CLEAR_MM: i32 = 100;
const CASE_ERROR_MM: i32 = 5;
const LINTEL_ERROR_MM: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Size {
    Short,
    Medium,
    Tall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    /// Wider than an opening, so the case is not standing upright.
    Tipped,
    /// It passed the lower opening and not the higher one.
    Inconsistent,
}

/// Reads which openings a case passed, lower first.
fn read(passes: [bool; 2]) -> Result<Size, Refusal> {
    match passes {
        [true, true] => Ok(Size::Short),
        [false, true] => Ok(Size::Medium),
        [false, false] => Ok(Size::Tall),
        [true, false] => Err(Refusal::Inconsistent),
    }
}

/// Orientation comes first. A tipped case would pass a height it does not have.
fn grade([width, height]: [i32; 2], lintels: [i32; 2]) -> Result<Size, Refusal> {
    if width > CLEAR_MM {
        return Err(Refusal::Tipped);
    }
    read(lintels.map(|lintel| height <= lintel))
}

const BASELINE: i32 = 240;
const PLATE: [i32; 3] = [20, 300, 40];
const OPENINGS_X: [i32; 2] = [45, 175];
const CASES_X: [i32; 3] = [350, 480, 610];
const LABELS: [[&str; 2]; 3] = [
    ["SHORT", "passes both"],
    ["MEDIUM", "passes the taller only"],
    ["TALL", "passes neither"],
];

/// The card, or its control: the same three silhouettes without the gauge.
fn card(gauge: bool) -> String {
    let (left, width) = if gauge { (0, 740) } else { (330, 410) };
    let mut svg = format!(
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="310" "#,
            r#"viewBox="{x} 0 {w} 310" font-family="sans-serif" text-anchor="middle">"#,
            "\n",
            r##"<path fill="#f3ead7" d="M{x} 0h{w}v310h-{w}z"/>"##,
            "\n"
        ),
        w = width,
        x = left,
    );
    if gauge {
        let [from, to, top] = PLATE;
        write!(
            svg,
            r##"<path fill="#2f3036" d="M{from} {BASELINE}V{top}H{to}V{BASELINE}"##
        )
        .unwrap();
        // The openings leave the plate's outline, so the card shows through.
        for (x, lintel) in OPENINGS_X.into_iter().zip(LINTELS_MM).rev() {
            write!(
                svg,
                "H{}V{}H{x}V{BASELINE}",
                x + CLEAR_MM,
                BASELINE - lintel
            )
            .unwrap();
        }
        svg.push_str("z\"/>\n");
        svg.push_str(
            "<text x=\"160\" y=\"26\" font-size=\"15\">Stand the case upright. Try both openings.</text>\n",
        );
    }
    for ((x, height), [name, rule]) in CASES_X.into_iter().zip(STOCK_MM).zip(LABELS) {
        let (top, middle) = (BASELINE - height, x + FACE_MM / 2);
        writeln!(
            svg,
            r##"<path fill="#4c3a32" d="M{x} {BASELINE}V{top}h{FACE_MM}V{BASELINE}z"/>"##
        )
        .unwrap();
        writeln!(
            svg,
            r#"<text x="{middle}" y="264" font-size="16">{name}</text>"#
        )
        .unwrap();
        if gauge {
            writeln!(
                svg,
                r#"<text x="{middle}" y="284" font-size="11">{rule}</text>"#
            )
            .unwrap();
        }
    }
    writeln!(
        svg,
        r##"<path stroke="#2f3036" stroke-width="2" d="M{} {}H{}"/>"##,
        left + 10,
        BASELINE + 1,
        left + width - 10
    )
    .unwrap();
    svg.push_str("</svg>\n");
    svg
}

#[test]
fn case_gauge_grades_all_24_extremes_with_18_mm_to_spare() {
    let mut margins = vec![];
    for (height, size) in STOCK_MM
        .into_iter()
        .zip([Size::Short, Size::Medium, Size::Tall])
    {
        for case_error in [-CASE_ERROR_MM, CASE_ERROR_MM] {
            for lintel_error in [-LINTEL_ERROR_MM, LINTEL_ERROR_MM] {
                let case = [FACE_MM + case_error, height + case_error];
                let lintels = LINTELS_MM.map(|lintel| lintel + lintel_error);
                assert_eq!(grade(case, lintels), Ok(size), "{case:?} {lintels:?}");
                margins.extend(lintels.map(|lintel| (lintel - case[1]).abs()));
            }
        }
    }
    assert_eq!(margins.len(), 24);
    assert_eq!(margins.iter().min(), Some(&18));
}

#[test]
fn case_gauge_refuses_a_tipped_tall_case_before_grading_it() {
    let [_, _, tall] = STOCK_MM;
    for error in [-CASE_ERROR_MM, 0, CASE_ERROR_MM] {
        let tipped = [tall + error, FACE_MM + error];
        assert_eq!(grade(tipped, LINTELS_MM), Err(Refusal::Tipped));
        // By height alone it would have read as short.
        assert_eq!(
            read(LINTELS_MM.map(|lintel| tipped[1] <= lintel)),
            Ok(Size::Short)
        );
    }
    assert_eq!(read([true, false]), Err(Refusal::Inconsistent));
}

#[test]
fn case_gauge_matches_the_stock_on_the_shop_shelves() {
    use crate::facade::{Facade, Finish, tests::bundles, tests::vectors};
    use bevy::prelude::*;
    let mut found = [0; 3];
    for house in &bundles()[0].region.settlement.buildings {
        let near = Facade::build(house).near;
        let timber = near.iter().find(|p| p.finish == Finish::Timber).unwrap();
        let points = vectors(&timber.mesh, Mesh::ATTRIBUTE_POSITION);
        // Every shelf case is one 12-triangle box, 70 mm deep.
        for at in (0..=points.len() - 36).step_by(3) {
            let solid = &points[at..at + 36];
            let low = solid.iter().copied().reduce(Vec3::min).unwrap();
            let size = solid.iter().copied().reduce(Vec3::max).unwrap() - low;
            let [x, y, z] = (size * 1000.).round().as_ivec3().to_array();
            if [x.min(z), x.max(z)] == [70, FACE_MM]
                && let Some(i) = STOCK_MM.iter().position(|&height| height == y)
            {
                found[i] += 1;
            }
        }
    }
    assert!(found.iter().all(|&count| count > 0), "{found:?}");
}

#[test]
fn case_gauge_cards_match_their_drawings() {
    for (gauge, name, drawn) in [
        (
            true,
            "2027-01-01-pass182-case-sorting-gauge.svg",
            include_str!("../../../docs/evidence/2027-01-01-pass182-case-sorting-gauge.svg"),
        ),
        (
            false,
            "2027-01-01-pass182-case-sorting-control.svg",
            include_str!("../../../docs/evidence/2027-01-01-pass182-case-sorting-control.svg"),
        ),
    ] {
        let want = card(gauge);
        // A checkout may use CRLF. The mismatch prints the whole card to save.
        assert!(drawn.replace("\r\n", "\n") == want, "{name}:\n{want}");
    }
    // Both openings and all three cases stand on the baseline at 1 px/mm.
    let sheet = card(true);
    for outline in [
        "H145V125H45V240",
        "H275V75H175V240",
        "M350 240V150h90V240z",
        "M480 240V100h90V240z",
        "M610 240V50h90V240z",
    ] {
        assert!(sheet.contains(outline), "{outline}");
    }
}
