use super::Layout;

fn sample() -> Layout {
    let frame = [0., 0., 1213., 675.];
    Layout {
        window_size: [1213., 675.],
        content_layout: [0., 0., 1213., 643.],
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
fn a_bounds_translation_can_clip_the_page_without_moving_the_frame() {
    let mut layout = sample();
    assert_eq!(layout.outcome(), "aligned");
    for offset in [32., -20., 2.] {
        layout.web_bounds[1] = offset;
        assert_eq!(layout.frame_shift(), 0.);
        assert_eq!(layout.bounds_shift(), offset.abs());
        assert_eq!(layout.outcome(), "still-offset");
    }
    layout.web_frame[1] = -18.;
    assert_eq!(layout.displacement(), 18.);
    layout.web_bounds[1] = 0.;
    assert!(layout.displaced());
    layout.web_frame = layout.content_bounds;
    assert_eq!(layout.outcome(), "aligned");
}

#[test]
fn ignore_small_bounds_changes_and_skip_scaled_or_invalid_views() {
    let mut layout = sample();
    layout.web_bounds[1] = 1.;
    assert_eq!(layout.outcome(), "aligned");
    for bounds in [
        [0., 32., 1213., 643.],
        [0., 32., 600., 675.],
        [0., f64::NAN, 1213., 675.],
    ] {
        layout.web_bounds = bounds;
        assert_eq!(layout.outcome(), "unconfirmed");
        assert!(!layout.displaced());
    }
}

#[test]
fn leave_rounding_docked_views_and_invalid_geometry_alone() {
    let mut layout = sample();
    for frame in [
        [0., 1., 1213., 675.],
        [0., 24., 1213., 619.],
        [0., 24., 800., 675.],
        [0., f64::INFINITY, 1213., 675.],
        [0., 24., f64::NAN, 675.],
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
    let json = serde_json::to_value(super::Sample {
        layout: sample(),
        safe_top: 32.,
        obscured_top: Some(32.),
    })
    .unwrap();
    let fields = json.as_object().unwrap();
    assert_eq!(fields.len(), 11);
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
    assert!(fields["safe_top"].is_number() && fields["obscured_top"].is_number());
    assert!(fields["fullscreen"].is_boolean());
}
