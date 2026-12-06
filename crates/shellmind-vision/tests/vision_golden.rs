use chrono::Utc;
use image::{Rgba, RgbaImage};
use shellmind_core::{
    A11yNode, A11yRole, A11yState, AppPaths, CaptureTransform, CapturedFrame, ElementSource,
    ErrorCode, ImageFormat, LogicalRect, OcrBlock, OcrEngineKind, OcrWord, PASSWORD_MASK,
    PhysicalRect, SafetyPolicy,
};
use shellmind_platform::{MockPlatformBackend, PlatformBackend};
use shellmind_vision::{
    OcrRouter, decode_image_bytes, detect_visual_boxes, encode_rgba, find_text_in_blocks,
    fuse_tri_layer, inspect_svg_str, preprocess_for_ocr, render_som_overlay_png,
};

#[test]
fn svg_golden_nested_transforms_symbol_cdata_and_preserve_aspect_ratio() {
    let svg = r##"
    <svg xmlns="http://www.w3.org/2000/svg"
         xmlns:xlink="http://www.w3.org/1999/xlink"
         width="600" height="300" viewBox="0 0 100 100"
         preserveAspectRatio="xMidYMid meet">
      <defs>
        <symbol id="icon-box" viewBox="0 0 20 20">
          <rect id="inner-rect" x="2" y="2" width="16" height="16"/>
        </symbol>
      </defs>
      <g transform="translate(10, 10) scale(2)">
        <use xlink:href="#icon-box" x="5" y="5" width="20" height="20"/>
        <circle id="dot" cx="10" cy="10" r="5"/>
        <text id="cdata-txt" x="0" y="30"><![CDATA[A > B & C < D]]></text>
      </g>
    </svg>
    "##;

    let parsed = inspect_svg_str(svg, true).unwrap();
    assert_eq!(parsed.texts.len(), 1);
    assert_eq!(parsed.texts[0].text, "A > B & C < D");

    // `viewBox="0 0 100 100"` inside `600x300` with `xMidYMid meet` -> scale=3.0, tx=150.0, ty=0.0
    // Circle at (10,10) r=5 -> after scale(2)+translate(10,10) = center(30,30) r=10 -> user_bbox=(20,20,20,20)
    // Viewport mapped: x = 150 + 20*3 = 210, y = 20*3 = 60, w = 60, h = 60
    let dot = parsed
        .shapes
        .iter()
        .find(|s| s.id.as_deref() == Some("dot"))
        .unwrap();
    assert!((dot.user_bbox.x - 20.0).abs() < 1e-4);
    assert!((dot.viewport_bbox.x - 210.0).abs() < 1e-4);
    assert!((dot.viewport_bbox.width - 60.0).abs() < 1e-4);

    // `<use xlink:href="#icon-box">` resolved inner rect
    assert!(
        parsed
            .shapes
            .iter()
            .any(|s| s.id.as_deref() == Some("inner-rect"))
    );
}

#[test]
fn multi_word_find_text_computes_exact_union_bbox_and_center() {
    let w1 = OcrWord {
        text: "Confirm".into(),
        text_raw: "Confirm".into(),
        confidence: 0.98,
        logical_bbox: LogicalRect::new(100.0, 200.0, 80.0, 24.0),
        image_bbox: PhysicalRect::new(100, 200, 80, 24),
    };
    let w2 = OcrWord {
        text: "Payment".into(),
        text_raw: "Payment".into(),
        confidence: 0.96,
        logical_bbox: LogicalRect::new(190.0, 200.0, 90.0, 24.0),
        image_bbox: PhysicalRect::new(190, 200, 90, 24),
    };
    let block = OcrBlock {
        text: "Confirm Payment".into(),
        text_raw: "Confirm Payment".into(),
        confidence: 0.97,
        logical_bbox: LogicalRect::new(100.0, 200.0, 180.0, 24.0),
        image_bbox: PhysicalRect::new(100, 200, 180, 24),
        words: vec![w1, w2],
    };

    let matches = find_text_in_blocks(&[block], "confirm payment", false);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].matched_text, "Confirm Payment");
    assert!((matches[0].match_bbox.x - 100.0).abs() < 1e-6);
    assert!((matches[0].match_bbox.width - 180.0).abs() < 1e-6);
    assert!((matches[0].match_center.x - 190.0).abs() < 1e-6);
    assert!((matches[0].match_center.y - 212.0).abs() < 1e-6);
}

#[tokio::test]
async fn script_aware_ocr_router_bypasses_english_native_for_bengali() {
    let base = std::env::temp_dir().join(format!("smv-ocr-{}", std::process::id()));
    let paths = AppPaths::from_root(&base);
    let router = OcrRouter::new(paths);
    let backend = MockPlatformBackend::new();

    let frame = CapturedFrame {
        width: 120,
        height: 40,
        rgba: vec![240_u8; 120 * 40 * 4],
        transform: CaptureTransform::identity(120, 40),
        captured_at: Utc::now(),
        sha256: "frame-1".into(),
    };

    // English is natively covered by MockPlatformBackend -> succeeds on Tier 1 Native.
    let eng = router
        .recognize_frame(
            &frame,
            &["eng".into()],
            OcrEngineKind::Auto,
            backend.native_ocr(),
        )
        .await
        .unwrap();
    assert_eq!(eng.engine_used, OcrEngineKind::Native);
    assert_ne!(eng.blocks.len(), 0);

    // Bengali (`ben`) is NOT covered by English-only native OCR -> must NOT silently use native!
    let ben_res = router
        .recognize_frame(
            &frame,
            &["eng".into(), "ben".into()],
            OcrEngineKind::Native,
            backend.native_ocr(),
        )
        .await;
    assert!(ben_res.is_err());
    assert_eq!(ben_res.unwrap_err().code(), ErrorCode::OcrEngineFailed);
}

#[test]
fn tri_layer_fusion_and_som_overlay_work_end_to_end() {
    let mut canvas = RgbaImage::from_pixel(320, 160, Rgba([18, 20, 26, 255]));
    // Draw a standalone visual icon at (240..290, 20..60) that is NOT in A11y or OCR.
    for y in 20..60 {
        for x in 240..290 {
            canvas.put_pixel(x, y, Rgba([239, 68, 68, 255]));
        }
    }

    // Verify preprocessing & multi-format encode/decode
    let prep = preprocess_for_ocr(&canvas);
    assert_eq!(prep.dimensions(), (320, 160));
    let webp = encode_rgba(&canvas, ImageFormat::Webp).unwrap();
    assert_eq!(decode_image_bytes(&webp).unwrap().width(), 320);

    let tf = CaptureTransform::identity(320, 160);
    let visual_boxes = detect_visual_boxes(&canvas, &tf);
    assert_ne!(visual_boxes.len(), 0);

    // Layer 1 A11y: unlabeled button + password field
    let a11y_root = A11yNode {
        uid: "root".into(),
        role: A11yRole::Window,
        name: "App".into(),
        value: None,
        description: None,
        states: A11yState {
            enabled: true,
            visible: true,
            ..Default::default()
        },
        bounds: None,
        native_handle: None,
        children: vec![
            A11yNode {
                uid: "btn".into(),
                role: A11yRole::Button,
                name: String::new(), // blank name -> should be enriched from overlapping OCR!
                value: None,
                description: None,
                states: A11yState {
                    enabled: true,
                    visible: true,
                    ..Default::default()
                },
                bounds: Some(LogicalRect::new(20.0, 20.0, 100.0, 36.0)),
                native_handle: None,
                children: vec![],
            },
            A11yNode {
                uid: "pw".into(),
                role: A11yRole::PasswordInput,
                name: "Secret".into(),
                value: Some("my-raw-password".into()),
                description: None,
                states: A11yState {
                    enabled: true,
                    visible: true,
                    password: true,
                    ..Default::default()
                },
                bounds: Some(LogicalRect::new(20.0, 80.0, 160.0, 32.0)),
                native_handle: None,
                children: vec![],
            },
        ],
    };

    // Layer 2 OCR: overlaps the unlabeled button
    let ocr_blocks = vec![OcrBlock {
        text: "Deploy".into(),
        text_raw: "Deploy".into(),
        confidence: 0.99,
        logical_bbox: LogicalRect::new(30.0, 26.0, 80.0, 24.0),
        image_bbox: PhysicalRect::new(30, 26, 80, 24),
        words: vec![],
    }];

    let fused = fuse_tri_layer(
        &a11y_root,
        &ocr_blocks,
        &visual_boxes,
        &tf,
        &SafetyPolicy::default(),
    );

    // Expect: @e1 (A11yAndOcr enriched to "Deploy"), @e2 (Password redacted), @e3 (VisualIcon)
    assert_eq!(fused.len(), 3);
    assert_eq!(fused[0].source, ElementSource::A11yAndOcr);
    assert_eq!(fused[0].name, "Deploy");
    assert_eq!(fused[1].value.as_deref(), Some(PASSWORD_MASK));
    assert_eq!(fused[2].source, ElementSource::VisualIcon);

    // Render Set-of-Mark PNG in RAM
    let som_png = render_som_overlay_png(&canvas, &fused, &tf).unwrap();
    assert!(som_png.starts_with(&[0x89, b'P', b'N', b'G']));
}
