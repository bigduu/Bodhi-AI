use super::Layout;

fn sample() -> Layout {
    let frame = [0., 0., 1213., 643.];
    Layout {
        window_size: [1213., 675.],
        content_layout: frame,
        content_frame: frame,
        content_bounds: frame,
        web_frame: frame,
        web_bounds: frame,
        zoom: 1.,
        scale: 2.,
        fullscreen: false,
    }
}

#[test]
fn translation_is_relative_to_the_parent_not_the_title_bar_or_page() {
    let mut layout = sample();
    layout.content_bounds[1] = 8.;
    layout.web_frame[1] = 8.;
    layout.web_bounds[1] = 24.;
    layout.zoom = 1.1;
    assert_eq!(layout.outcome(), "aligned");
    for offset in [24., -18., 2.] {
        layout.web_frame[1] = 8. + offset;
        assert!(layout.displaced());
        assert_eq!(layout.displacement(), offset.abs());
        assert_eq!(layout.outcome(), "still-offset");
    }
}

#[test]
fn leave_rounding_docked_views_and_invalid_geometry_alone() {
    let mut layout = sample();
    for frame in [
        [0., 1., 1213., 643.],
        [0., 24., 1213., 619.],
        [0., 24., 800., 643.],
        [0., f64::INFINITY, 1213., 643.],
        [0., 24., f64::NAN, 643.],
    ] {
        layout.web_frame = frame;
        assert!(!layout.displaced());
    }
    assert_eq!(layout.outcome(), "unconfirmed");
    layout.web_frame = [0., 24., 0., 0.];
    layout.content_bounds = [0.; 4];
    assert!(!layout.displaced());
}

#[test]
fn geometry_is_an_allow_list_of_numeric_fields_and_a_fullscreen_flag() {
    let json = serde_json::to_value(sample()).unwrap();
    let fields = json.as_object().unwrap();
    assert_eq!(fields.len(), 9);
    for key in [
        "window_size",
        "content_layout",
        "content_frame",
        "content_bounds",
        "web_frame",
        "web_bounds",
    ] {
        assert!(fields[key]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v.is_number()));
    }
    assert!(fields["zoom"].is_number() && fields["scale"].is_number());
    assert!(fields["fullscreen"].is_boolean());
}
