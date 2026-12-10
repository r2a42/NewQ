use super::*;

fn show_with(kinds: &[CueType]) -> (Show, Vec<CueId>) {
    let mut show = Show::default();
    show.add_display();
    show.add_audio_output();
    show.add_bus();
    let mut ids = Vec::new();
    for ty in kinds {
        let c = show.make_cue(*ty, None, show.cues.len());
        ids.push(c.id);
        show.cues.push(c);
    }
    (show, ids)
}

fn media(show: &Show, id: CueId) -> &MediaCue {
    show.cue(id).unwrap().kind.media().unwrap()
}

#[test]
fn every_playback_setting_has_a_part() {
    let m = MediaCue::new(PathBuf::new(), None);
    assert_eq!(media_field_parts(&m), 35);
}

#[test]
fn the_tabs_of_each_kind() {
    assert_eq!(parts_of(CueType::Video), Part::ALL);
    assert!(!parts_of(CueType::Audio).contains(&Part::Geometry));
    assert!(!parts_of(CueType::Image).contains(&Part::Levels));
    assert_eq!(parts_of(CueType::Unknown), [Part::Basics, Part::Triggers]);
    for ty in TEMPLATE_KINDS {
        let parts = parts_of(ty);
        assert_eq!(parts[..2], [Part::Basics, Part::Triggers], "{ty:?}");
    }
}

#[test]
fn a_show_without_templates_loads_and_writes_none() {
    let (show, _) = show_with(&[CueType::Video]);
    let json = serde_json::to_string(&show).unwrap();
    assert!(!json.contains("templates"), "the default isn't written");
    let back: Show = serde_json::from_str(&json).unwrap();
    assert!(back.templates.is_empty());
    // An older show, written before there were templates.
    let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
    v.as_object_mut().unwrap().remove("templates");
    let old: Show = serde_json::from_value(v).unwrap();
    assert!(old.templates.is_empty());
}

#[test]
fn templates_are_saved_and_read_back_and_a_later_kind_is_kept_unused() {
    let (mut show, ids) = show_with(&[CueType::Video]);
    let mut c = show.cue(ids[0]).unwrap().clone();
    c.kind.media_mut().unwrap().fade_in = 2.5;
    show.set_template(&c);
    let mut v = serde_json::to_value(&show).unwrap();
    let list = v["templates"].as_array_mut().unwrap();
    assert_eq!(list.len(), 1);
    // A later NewQ's kind, and one that isn't a cue at all.
    list.push(serde_json::json!({
        "id": 9999, "number": "", "name": "Hologram template",
        "kind": {"Hologram": {"depth": 3}}
    }));
    list.push(serde_json::json!("not a cue"));
    let back: Show = serde_json::from_value(v).unwrap();
    assert_eq!(back.templates.len(), 2, "the unreadable one is left out");
    assert_eq!(
        back.template(CueType::Video)
            .unwrap()
            .kind
            .media()
            .unwrap()
            .fade_in,
        2.5
    );
    let json = serde_json::to_string(&back).unwrap();
    assert!(json.contains("Hologram"), "a later kind is written back");
    assert!(back.templates.iter().any(|t| !t.kind.is_known()));
    // Never used: no kind of this NewQ matches it.
    let mut back = back;
    let w = back.make_cue(CueType::Wait, None, 0);
    assert!(matches!(w.kind, CueKind::Wait(_)));
}

#[test]
fn a_new_cue_starts_with_its_kinds_template_and_keeps_its_own() {
    let (mut show, ids) = show_with(&[CueType::Video]);
    let second = show.outputs[1].id;
    let mut t = show.cue(ids[0]).unwrap().clone();
    {
        let m = t.kind.media_mut().unwrap();
        m.fade_in = 1.5;
        m.layer = 4;
        m.output = Some(second);
        m.volume_db = -6.0;
        m.file = PathBuf::from("/media/template.mp4");
    }
    t.pre_wait = 2.0;
    t.color = Some(CueColor::Blue);
    t.notes = "check the projector".into();
    t.hotkey = Some("Q".into());
    show.set_template(&t);
    let template = show.template(CueType::Video).unwrap().clone();
    assert!(template.kind.media().unwrap().file.as_os_str().is_empty());
    assert_eq!(template.hotkey, None, "a template fires nothing");

    let c = show.make_cue(CueType::Video, Some(PathBuf::from("/media/new.mp4")), 1);
    assert_ne!(c.id, template.id);
    assert_eq!(c.name, "new");
    assert_eq!(c.number, "2");
    let m = c.kind.media().unwrap();
    assert_eq!(m.file, PathBuf::from("/media/new.mp4"));
    assert_eq!((m.fade_in, m.layer, m.volume_db), (1.5, 4, -6.0));
    assert_eq!(m.output, Some(second));
    assert_eq!((c.pre_wait, c.color), (2.0, Some(CueColor::Blue)));
    assert_eq!(c.notes, "check the projector");
    assert_eq!(c.hotkey, None);
    // Other kinds are as before.
    let a = show.make_cue(CueType::Audio, None, 1);
    assert_eq!(a.kind.media().unwrap().fade_in, 0.0);
    assert_eq!(a.pre_wait, 0.0);

    // The display removed since: the new cue keeps its own.
    show.outputs.retain(|o| o.id != second);
    let c = show.make_cue(CueType::Video, None, 1);
    assert_eq!(c.kind.media().unwrap().output, Some(show.outputs[0].id));
    assert_eq!(c.kind.media().unwrap().layer, 4);

    // Back to NewQ's own.
    show.reset_template(CueType::Video);
    let c = show.make_cue(CueType::Video, None, 1);
    assert_eq!(c.kind.media().unwrap().fade_in, 1.0, "NewQ's own fade");
    assert!(show.templates.is_empty());
}

#[test]
fn a_fade_keeps_its_target_and_a_clock_its_words() {
    let (mut show, ids) = show_with(&[CueType::Audio, CueType::Fade, CueType::Text]);
    let mut fade = show.cue(ids[1]).unwrap().clone();
    if let CueKind::Fade(f) = &mut fade.kind {
        f.duration = 7.0;
    }
    show.set_template(&fade);
    let mut text = show.cue(ids[2]).unwrap().clone();
    if let CueKind::Text(t) = &mut text.kind {
        t.size = 99.0;
        t.text = "Template words".into();
    }
    show.set_template(&text);

    let f = show.make_cue(CueType::Fade, None, 1);
    let CueKind::Fade(f) = &f.kind else { panic!() };
    assert_eq!(f.duration, 7.0);
    assert_eq!(
        f.target,
        Some(ids[0]),
        "the sound before it, as without a template"
    );

    let clock = show.make_cue(CueType::Clock, None, 3);
    let CueKind::Text(t) = &clock.kind else {
        panic!()
    };
    assert_eq!(t.size, 99.0, "the text template's look");
    assert!(
        matches!(t.source, TextSource::Clock { .. }),
        "still a clock"
    );
    assert_eq!(t.text, crate::live_text::PLACEHOLDER);
    let plain = show.make_cue(CueType::Text, None, 3);
    let CueKind::Text(t) = &plain.kind else {
        panic!()
    };
    assert_eq!(
        t.text, "Template words",
        "a plain text takes the template's words"
    );
    assert_eq!(t.size, 99.0);
}

#[test]
fn a_control_cue_named_for_its_action_follows_the_templates() {
    let (mut show, ids) = show_with(&[CueType::Control]);
    let mut c = show.cue(ids[0]).unwrap().clone();
    let other = ControlAction::ALL
        .into_iter()
        .find(|a| *a != ControlAction::default())
        .unwrap();
    if let CueKind::Control(k) = &mut c.kind {
        k.action = other;
    }
    show.set_template(&c);
    let made = show.make_cue(CueType::Control, None, 1);
    assert_eq!(made.name, other.label());
}

#[test]
fn paste_properties_by_group_onto_mixed_kinds() {
    let (mut show, ids) = show_with(&[
        CueType::Video,
        CueType::Image,
        CueType::Audio,
        CueType::Wait,
        CueType::Video,
    ]);
    let (video, image, audio, wait, video2) = (ids[0], ids[1], ids[2], ids[3], ids[4]);
    let second = show.outputs[1].id;
    let bus = show.audio_buses[0].id;
    let mut from = show.cue(video).unwrap().clone();
    from.pre_wait = 3.0;
    from.hotkey = Some("Z".into());
    from.color = Some(CueColor::Red);
    from.notes = "from".into();
    {
        let m = from.kind.media_mut().unwrap();
        m.output = Some(second);
        m.layer = 7;
        m.transform.x = 0.25;
        m.opacity = 0.5;
        m.fade_in = 4.0;
        m.end = Some(12.0);
        m.loop_media = true;
        m.volume_db = -12.0;
        m.audio_bus = Some(bus);
        m.effects.push(Effect::new(EffectKind::VIDEO[0]));
        m.effects.push(Effect::new(EffectKind::AUDIO[0]));
    }
    let all = [image, audio, wait, video2];
    // Geometry: onto the picture and the other video, never the sound or the wait.
    assert_eq!(
        show.paste_properties(&from, &all, &[PropGroup::Geometry]),
        2
    );
    assert_eq!(media(&show, image).layer, 7);
    assert_eq!(media(&show, image).output, Some(second));
    assert_eq!(media(&show, image).transform.x, 0.25);
    assert_eq!(media(&show, video2).opacity, 0.5);
    assert_eq!(media(&show, audio).layer, 0);
    // Levels: onto what has sound.
    assert_eq!(show.paste_properties(&from, &all, &[PropGroup::Levels]), 2);
    assert_eq!(media(&show, audio).volume_db, -12.0);
    assert_eq!(media(&show, audio).audio_bus, Some(bus));
    assert_eq!(media(&show, image).volume_db, 0.0);
    // Time: fades onto all three; the out point only onto the same kind.
    show.paste_properties(&from, &all, &[PropGroup::Time]);
    assert_eq!(media(&show, image).fade_in, 4.0);
    assert_eq!(media(&show, audio).fade_in, 4.0);
    assert_eq!(media(&show, video2).end, Some(12.0));
    assert_eq!(
        media(&show, image).end,
        None,
        "a picture's hold isn't an out point"
    );
    assert_eq!(media(&show, audio).end, None);
    // Effects: each takes the ones it can have.
    show.paste_properties(&from, &all, &[PropGroup::Effects]);
    let kinds = |id| -> Vec<bool> {
        media(&show, id)
            .effects
            .iter()
            .map(|e| e.kind.is_sound())
            .collect()
    };
    assert_eq!(kinds(image), [false]);
    assert_eq!(kinds(audio), [true]);
    assert_eq!(kinds(video2), [false, true]);
    // Triggers, colour and notes: onto every cue; never the hotkey.
    show.paste_properties(
        &from,
        &all,
        &[PropGroup::Triggers, PropGroup::Colour, PropGroup::Notes],
    );
    for id in all {
        let c = show.cue(id).unwrap();
        assert_eq!(c.pre_wait, 3.0);
        assert_eq!(c.color, Some(CueColor::Red));
        assert_eq!(c.notes, "from");
        assert_eq!(c.hotkey, None);
    }
    assert!(!PropGroup::Geometry.applies(&from.kind, &show.cue(audio).unwrap().kind));
    let offered = groups_for(&from.kind, &[&show.cue(wait).unwrap().kind]);
    assert_eq!(
        offered,
        [PropGroup::Triggers, PropGroup::Colour, PropGroup::Notes]
    );
}

#[test]
fn pasting_from_another_show_keeps_the_routing_this_one_has() {
    let (mut show, ids) = show_with(&[CueType::Video]);
    let was = media(&show, ids[0]).output;
    let mut from = show.cue(ids[0]).unwrap().clone();
    {
        let m = from.kind.media_mut().unwrap();
        m.output = Some(OutputId(4242));
        m.also_on = vec![OutputId(4243)];
        m.audio_output = Some(AudioOutputId(4244));
        m.audio_bus = Some(BusId(4245));
        m.layer = 2;
    }
    show.paste_properties(&from, &ids, &[PropGroup::Geometry, PropGroup::Levels]);
    let m = media(&show, ids[0]);
    assert_eq!(m.output, was);
    assert!(m.also_on.is_empty());
    assert_eq!(m.audio_output, None);
    assert_eq!(m.audio_bus, None);
    assert_eq!(m.layer, 2);
}

#[test]
fn fades_paste_onto_fades() {
    let (mut show, ids) = show_with(&[CueType::Fade, CueType::Fade, CueType::Video]);
    let mut from = show.cue(ids[0]).unwrap().clone();
    if let CueKind::Fade(f) = &mut from.kind {
        f.duration = 9.0;
        f.volume_db = Some(-3.0);
        f.geometry.x = Some(0.5);
    }
    let n = show.paste_properties(
        &from,
        &ids[1..],
        &[PropGroup::Time, PropGroup::Levels, PropGroup::Geometry],
    );
    assert_eq!(n, 1, "the fade, not the video");
    // (A fade's duration is on its Basics, which isn't pasted.)
    let CueKind::Fade(f) = &show.cue(ids[1]).unwrap().kind else {
        panic!()
    };
    assert_eq!(
        (f.duration, f.volume_db, f.geometry.x),
        (3.0, Some(-3.0), Some(0.5))
    );
}

#[test]
fn a_slide_show_made_the_template_makes_no_group_a_slide_show() {
    let (mut show, ids) = show_with(&[CueType::Group]);
    let mut g = show.cue(ids[0]).unwrap().clone();
    if let CueKind::Group(gc) = &mut g.kind {
        gc.slides = Some(SlideShow::default());
        gc.mode = GroupMode::Playlist;
    }
    show.set_template(&g);
    let made = show.make_cue(CueType::Group, None, 1);
    let CueKind::Group(gc) = &made.kind else {
        panic!()
    };
    assert!(gc.slides.is_none());
    assert_eq!(gc.mode, GroupMode::Playlist, "the rest is the template's");
}

#[test]
fn every_kind_can_have_a_template_and_new_cues_take_it() {
    let mut show = Show::default();
    for ty in TEMPLATE_KINDS {
        show.new_template(ty);
        let t = show.template_mut(ty).expect("made");
        t.pre_wait = 1.25;
        let made = show.make_cue(ty, None, 0);
        assert_eq!(made.kind.cue_type(), ty);
        assert_eq!(made.pre_wait, 1.25, "{ty:?}");
        assert_eq!(
            made.name,
            show.plain_cue(ty, None, 0).name,
            "{ty:?}: its own name"
        );
    }
    assert_eq!(show.templates.len(), TEMPLATE_KINDS.len());
}
