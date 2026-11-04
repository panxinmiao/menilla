use super::*;
#[test]
fn filtering_a_real_tooltip_keeps_its_text_and_plate_without_hiding_other_widgets() {
    let mut script = UiScript::new().unwrap();
    script.set_screen_size(800., 600.);
    let xml = r#"<Ui>
      <Font name="TipFont" font="Fonts\FRIZQT__.TTF" virtual="true"><FontHeight><AbsValue val="14"/></FontHeight></Font>
      <GameTooltip name="OnlyTipTemplate" virtual="true"><Layers><Layer level="ARTWORK">
        <FontString name="$parentTextLeft1" inherits="TipFont"><Anchors><Anchor point="TOPLEFT"><Offset><AbsDimension x="10" y="-10"/></Offset></Anchor></Anchors></FontString>
        <FontString name="$parentTextRight1" inherits="TipFont"><Anchors><Anchor point="RIGHT" relativeTo="$parentTextLeft1" relativePoint="LEFT"/></Anchors></FontString>
      </Layer></Layers></GameTooltip>
    </Ui>"#;
    let report =
        benilla_ui::loader::load(&script, &benilla_ui::framexml::parse(xml).unwrap(), &|_| {
            None
        });
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    script
        .run(
            r#"
      local other=CreateFrame("Frame","OtherHud")
      other:SetPoint("TOPLEFT",40,-40); other:SetWidth(100); other:SetHeight(30)
      local t=other:CreateTexture(nil,"BACKGROUND"); t:SetAllPoints(other); t:SetTexture(1,0,0)
      local tip=CreateFrame("GameTooltip","OnlyTip",nil,"OnlyTipTemplate")
      tip:SetOwner(other,"ANCHOR_RIGHT"); tip:AddLine("Actual item detail",1,1,1); tip:Show()
    "#,
        )
        .unwrap();
    let requests = script.fontstrings_needing_measure();
    let measured = requests
        .iter()
        .map(|r| (r.id, 120., 14., r.key))
        .collect::<Vec<_>>();
    script.set_measured_text_unwrapped(&measured);
    script.resolve();
    let all = extract_frame_quads(&script, None);
    assert!(all
        .iter()
        .any(|quad| script.quad_owner_name(quad.target).as_deref() == Some("OtherHud")));
    let tooltip = extract_frame_quads(&script, Some("OnlyTip"));
    assert!(!tooltip.is_empty());
    assert!(tooltip
        .iter()
        .all(|quad| script.quad_owner_name(quad.target).as_deref() == Some("OnlyTip")));
    assert!(tooltip.iter().any(
        |quad| matches!(&quad.content,QuadContent::Text{text,..} if text.as_deref()==Some("Actual item detail"))
    ));
    assert!(
        script.frame_visible("OtherHud"),
        "filtering must not mutate source visibility"
    );
    assert_eq!(extract_frame_quads(&script, None).len(), all.len());
}
