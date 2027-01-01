use super::*;

fn line() -> Layer {
    Layer::new("折线", vec![vec![[10., 20.], [30., 20.], [30., 30.]]])
}

#[test]
fn ddw_round_trip_keeps_arrangement_and_generated_paths() {
    let mut project = Project {
        text: "风景\n图 1".into(),
        style: Style::Neat,
        layout: TextLayout {
            size: 11.,
            align: 1,
            ..Default::default()
        },
        art: vec![line(), Layer::template(0)],
        art_first: true,
        optimize: false,
        ..Default::default()
    };
    project.change(0, Change::Hide);
    let bytes = serde_json::to_vec_pretty(&project).unwrap();
    let loaded = Project::open(&bytes).unwrap();
    assert_eq!(loaded, project);
    assert_eq!(
        loaded.document().unwrap().svg(),
        project.document().unwrap().svg()
    );

    let mut json = serde_json::to_value(&project).unwrap();
    json["version"] = 99.into();
    assert!(Project::open(&serde_json::to_vec(&json).unwrap()).is_err());
    json["version"] = 1.into();
    json["art"][0]["paths"][0][0][0] = 211.into();
    assert!(Project::open(&serde_json::to_vec(&json).unwrap()).is_err());
    assert!(Project::open(&bytes[..bytes.len() / 2]).is_err());
}

#[test]
fn mixed_page_keeps_text_and_art_as_separate_contacts_in_both_orders() {
    let mut project = Project {
        text: "A4".into(),
        art: vec![line()],
        ..Default::default()
    };
    let letters = Document::new("A4", project.style).unwrap();
    let polyline = vec![P(277., 10.), P(277., 30.), P(267., 30.)];
    for art_first in [false, true] {
        project.art_first = art_first;
        let page = project.document().unwrap();
        let mut expected = letters.strokes.clone();
        expected.insert(if art_first { 0 } else { expected.len() }, polyline.clone());
        assert_eq!(page.strokes, expected);
        assert_eq!((page.chars, page.original), (2, letters.original + 1));
        assert!((page.writing_mm - letters.writing_mm - 30.).abs() < 0.001);
        assert_eq!(page.svg().matches("<path d=").count(), expected.len());
    }
    project.text_visible = false;
    let drawing = project.document().unwrap();
    assert_eq!(drawing.chars, 0);
    assert_eq!(drawing.strokes, vec![polyline]);
    project.change(0, Change::Hide);
    assert!(project.document().is_err());
    project.text_visible = true;
    assert_eq!(project.document().unwrap().strokes, letters.strokes);
}

#[test]
fn layer_editing_returns_a_valid_selection_and_preserves_copies() {
    let mut project = Project {
        art: vec![line()],
        ..Default::default()
    };
    assert_eq!(project.change(99, Change::Delete), None);
    assert_eq!(project.change(0, Change::Copy), Some(1));
    assert_eq!(project.art[0], line());
    assert_eq!(project.art[1].extent(), [15., 25., 35., 35.]);
    let original = project.document().unwrap().strokes;
    assert_eq!(project.change(1, Change::Earlier), Some(0));
    assert_eq!(project.change(0, Change::Earlier), Some(0));
    let swapped = project.document().unwrap();
    assert_eq!(swapped.strokes, [original[1].clone(), original[0].clone()]);
    assert_eq!(project.change(0, Change::Later), Some(1));
    assert_eq!(project.change(1, Change::Later), Some(1));
    assert_eq!(project.document().unwrap().strokes, original);
    assert_eq!(project.change(1, Change::Delete), Some(0));
    assert_eq!(project.change(0, Change::Delete), None);
    assert!(project.art.is_empty());
    assert!(project.document().is_err());
}

#[test]
fn freehand_line_and_closed_shapes_keep_their_expected_geometry() {
    let drag = [[80., 90.], [60., 53.], [20., 40.]];
    assert!(Tool::Select.shape(&drag).is_empty());
    assert_eq!(Tool::Pen.shape(&drag), drag);
    assert_eq!(Tool::Line.shape(&drag), [drag[0], drag[2]]);
    for tool in [Tool::Box, Tool::Star, Tool::Ellipse] {
        assert!(tool.shape(&drag[..1]).is_empty());
        assert!(tool.shape(&[[1., 2.], [1., 3.]]).is_empty());
        let path = tool.shape(&drag);
        assert!(path.len() >= 5);
        assert_eq!(path.first(), path.last());
        assert!(
            path.iter()
                .all(|p| (20.0..=80.).contains(&p[0]) && (40.0..=90.).contains(&p[1]))
        );
        assert!(path.windows(2).all(|w| w[0] != w[1]));
    }
}

#[test]
fn hit_testing_checks_segment_distance_and_visibility() {
    let mut layer = line();
    assert!(layer.hit([22., 20.3], 0.4));
    assert!(layer.hit([30.2, 30.2], 0.3));
    assert!(!layer.hit([20., 25.], 0.5));
    assert!(!layer.hit([30., 31.], 0.5));
    layer.visible = false;
    assert!(!layer.hit([10., 20.], 0.5));
}

#[test]
fn fitting_rotating_and_shifting_preserve_proportions_and_page_limits() {
    let mut layer = Layer::imported("线稿", line().paths).unwrap();
    assert_eq!(layer.extent(), [10., 101., 200., 196.]);
    layer.transform(Change::Mirror);
    assert_eq!(layer.paths[0][0], [200., 101.]);
    layer.transform(Change::Turn);
    assert_eq!(layer.extent(), [57.5, 53.5, 152.5, 243.5]);
    layer.transform(Change::Shift(-500., 500.));
    assert_eq!(layer.extent(), [0., 107., 95., 297.]);
    layer.transform(Change::Center);
    layer.transform(Change::Scale(5.));
    let [l, t, r, b] = layer.extent();
    assert!((r - l - (b - t) * 0.5).abs() < 0.001);
    assert!((b - t - 297.).abs() < 0.001);
    assert!(
        Project {
            art: vec![layer],
            ..Default::default()
        }
        .document()
        .is_ok()
    );
    let horizontal = Layer::imported("横", vec![vec![[0., 0.], [1., 0.]]]).unwrap();
    assert_eq!(horizontal.extent(), [10., 148.5, 200., 148.5]);
}

#[test]
fn rejects_empty_degenerate_or_nonfinite_paths_before_rendering() {
    for p in [[f32::NAN, 3.], [4., f32::INFINITY], [1e15, 0.]] {
        assert!(Layer::imported("错误", vec![vec![[1., 2.], p]]).is_err());
    }
    let clean = Layer::new(
        "去重",
        vec![vec![], vec![CENTER], vec![CENTER, CENTER, [5., 5.]]],
    );
    assert_eq!(clean.paths, vec![vec![CENTER, [5., 5.]]]);
    for paths in [
        vec![],
        vec![vec![]],
        vec![vec![CENTER]],
        vec![vec![CENTER, CENTER]],
        vec![vec![CENTER, [0., 297.1]]],
        vec![vec![CENTER, [-1., 0.]]],
        vec![vec![CENTER, [f32::NAN, 0.]]],
    ] {
        let layer = Layer {
            name: "坏路径".into(),
            paths,
            visible: true,
        };
        let project = Project {
            art: vec![layer],
            ..Default::default()
        };
        assert!(project.document().is_err());
    }
}

#[test]
fn routing_reduces_air_travel_without_bridging_or_removing_ink() {
    let paths = vec![
        vec![[20., 145.], [22., 149.], [24., 150.]],
        vec![[199., 150.], [190., 150.]],
        vec![[85., 148.5], [100., 148.5]],
    ];
    let mut project = Project {
        art: vec![Layer::new("线", paths.clone())],
        optimize: false,
        ..Default::default()
    };
    let original = project.document().unwrap();
    assert_eq!(
        shorter(&paths, CENTER, false),
        [(0, false), (1, false), (2, false)]
    );
    let order = shorter(&paths, CENTER, true);
    assert_eq!(order.first(), Some(&(2, true)));
    project.optimize = true;
    let better = project.document().unwrap();
    assert!(better.travel_mm < original.travel_mm);
    assert!((better.writing_mm - original.writing_mm).abs() < 0.001);
    assert_eq!(better.strokes.len(), original.strokes.len());
    let mut seen = vec![false; original.strokes.len()];
    for ((index, reverse), stroke) in order.into_iter().zip(&better.strokes) {
        assert!(!seen[index]);
        seen[index] = true;
        let mut expected = original.strokes[index].clone();
        if reverse {
            expected.reverse();
        }
        assert_eq!(stroke, &expected);
    }
    assert!(seen.into_iter().all(|v| v));
}

#[test]
fn all_templates_export_entire_visible_paths_in_portrait_coordinates() {
    for i in 0..=3 {
        let layer = Layer::template(i);
        let expected = layer.paths.len();
        let project = Project {
            art: vec![layer],
            ..Default::default()
        };
        let doc = project.document().unwrap();
        assert_eq!(doc.strokes.len(), expected);
        assert!(doc.writing_mm > 0.);
        assert_eq!(doc.svg().matches("<path d=").count(), expected);
        if i == 0 {
            assert!(doc.svg().contains("9.0000 9.0000"));
        }
    }
}
