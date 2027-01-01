//! System fonts for the scripts the bundled ones lack.

use iced::advanced::graphics::text::cosmic_text::fontdb::{Database, FaceInfo, Style, Weight};

/// Chinese and Japanese sans families that ship without a Medium weight.
const FAMILIES: [&str; 4] = ["Noto Sans CJK", "Microsoft YaHei", "Yu Gothic", "Meiryo"];

/// Lets Medium text fall back to the Regular face of a sans family with no
/// Medium of its own. The fallback takes only faces of the exact weight asked
/// for, so Medium labels would otherwise end up in a serif.
pub fn offer_cjk_as_medium(db: &mut Database) {
    let named = |face: &FaceInfo| {
        face.families.first().map(|(name, _)| name.clone()).filter(|name| FAMILIES.iter().any(|f| name.starts_with(f)))
    };
    let has_medium: Vec<String> = db.faces().filter(|f| f.weight == Weight::MEDIUM).filter_map(named).collect();
    let stand_ins: Vec<FaceInfo> = db
        .faces()
        .filter(|f| f.weight == Weight::NORMAL && f.style == Style::Normal)
        .filter(|f| named(f).is_some_and(|name| !has_medium.contains(&name)))
        .map(|f| FaceInfo { weight: Weight::MEDIUM, ..f.clone() })
        .collect();
    for face in stand_ins {
        db.push_face_info(face);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database(faces: &[(&str, Weight)]) -> Database {
        let mut db = Database::new();
        db.load_font_data(include_bytes!("../../assets/fonts/NotoSans-Regular.ttf").to_vec());
        let sample = db.faces().next().unwrap().clone();
        for (name, weight) in faces {
            let mut face = sample.clone();
            face.families[0].0 = (*name).to_owned();
            face.weight = *weight;
            db.push_face_info(face);
        }
        db
    }

    fn mediums(db: &Database) -> Vec<&str> {
        db.faces().filter(|f| f.weight == Weight::MEDIUM).map(|f| f.families[0].0.as_str()).collect()
    }

    #[test]
    fn only_sans_families_without_a_medium_get_one() {
        let mut db = database(&[
            ("Noto Sans CJK JP", Weight::NORMAL),
            ("Noto Sans CJK JP", Weight::BOLD),
            ("Noto Serif CJK JP", Weight::NORMAL),
            ("Yu Gothic", Weight::NORMAL),
            ("Yu Gothic", Weight::MEDIUM),
        ]);
        offer_cjk_as_medium(&mut db);
        let mut found = mediums(&db);
        found.sort_unstable();
        assert_eq!(found, ["Noto Sans CJK JP", "Yu Gothic"]);
    }
}
