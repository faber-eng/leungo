//! Chooses the output Leungo plays to on macOS. The system output itself is
//! left alone: the audio tap hears every app whichever device it plays to.

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pick_output(outputs: &[String], default: Option<&str>, pinned: &str) -> Option<String> {
    let pinned = pinned.to_lowercase();
    let chosen = outputs
        .iter()
        .find(|o| o.to_lowercase() == pinned)
        .or_else(|| outputs.iter().find(|o| o.to_lowercase().contains(&pinned)))
        .filter(|_| !pinned.is_empty());
    chosen
        .cloned()
        .or_else(|| default.map(str::to_string))
        .or_else(|| outputs.first().cloned())
}

/// Up to v0.4.0 the system output was a loopback driver while Leungo ran,
/// with the real one noted in `route.json`. After an unclean exit of such a
/// version the output is still the driver.
#[cfg(target_os = "macos")]
fn undo_loopback_routing() {
    use leungo_standalone::route;
    let path = leungo_core::paths::legacy_route_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };
    let original = serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|v| v["original"].as_str().and_then(route::find));
    if let Some(original) = original
        && route::default_output().is_some_and(|d| route::is_virtual(d.id))
        && let Err(e) = route::set_default_output(original.id)
    {
        tracing::warn!("could not restore the system output: {e:#}");
        return;
    }
    let _ = std::fs::remove_file(&path);
}

#[cfg(target_os = "macos")]
pub fn resolve_output(pinned: &str) -> anyhow::Result<String> {
    use anyhow::Context;
    use leungo_standalone::route;
    undo_loopback_routing();
    let default = route::default_output();
    let mut names: Vec<String> = route::real_outputs().into_iter().map(|o| o.name).collect();
    if let Some(idle) = route::find(pinned).filter(|o| !route::is_virtual(o.id))
        && !names.contains(&idle.name)
    {
        names.push(idle.name);
    }
    let real_default = default
        .as_ref()
        .filter(|o| !route::is_virtual(o.id))
        .map(|o| o.name.as_str());
    let name = pick_output(&names, real_default, pinned).context("no output device to play to")?;

    // A Bluetooth headset that is not the system output reports no output
    // streams, and becoming the system output is what wakes it.
    if let Some(device) = route::find(&name)
        && default.map(|d| d.id) != Some(device.id)
        && !route::has_output_streams(device.id)
        && route::set_default_output(device.id).is_ok()
    {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::pick_output;

    fn outs() -> Vec<String> {
        ["MacBook Air Speakers", "AB17X USB Audio", "AB17X"]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn a_pinned_output_wins_and_an_exact_name_beats_a_fragment() {
        let pick = |p| pick_output(&outs(), Some("MacBook Air Speakers"), p);
        assert_eq!(pick("AB17X").as_deref(), Some("AB17X"));
        assert_eq!(pick("ab17x usb").as_deref(), Some("AB17X USB Audio"));
    }

    #[test]
    fn a_missing_or_empty_pin_follows_the_system_output() {
        let pick = |p| pick_output(&outs(), Some("Idle Speakers"), p);
        assert_eq!(pick("").as_deref(), Some("Idle Speakers"));
        assert_eq!(pick("Unplugged").as_deref(), Some("Idle Speakers"));
    }

    #[test]
    fn without_a_usable_system_output_the_first_real_one_is_used() {
        assert_eq!(
            pick_output(&outs(), None, "").as_deref(),
            Some("MacBook Air Speakers")
        );
        assert_eq!(pick_output(&[], None, ""), None);
    }
}
