use super::*;

#[test]
fn strict_update_requests_do_not_accept_paths_proofs_or_versions() {
    let valid = [
        json!({"action":"tick"}),
        json!({"action":"check"}),
        json!({"action":"mirror"}),
        json!({"action":"leaveMirror"}),
        json!({"action":"stageMirror","ticket":13}),
        json!({"action":"download","ticket":92}),
        json!({"action":"install","ticket":1}),
        json!({"action":"setChannel","channel":"beta"}),
        json!({"action":"setChannel","channel":"stable"}),
        json!({"action":"setSyncCli","enabled":false}),
        json!({"action":"setAutomatic","enabled":true}),
        json!({"action":"setDownload","enabled":true}),
        json!({"action":"setExit","enabled":true}),
    ];
    for mut value in valid {
        assert!(serde_json::from_value::<Request>(value.clone()).is_ok());
        value["path"] = json!("evil");
        assert!(serde_json::from_value::<Request>(value).is_err());
    }
    for value in [
        json!({"action":"setChannel","channel":"nightly"}),
        json!({"action":"tick","url":"https://example.test"}),
        json!({"action":"download","ticket":-1}),
        json!({"action":"install","version":"9999"}),
        json!({"action":"install","ticket":1,"approved":true}),
        json!({"action":"quit"}),
        json!({"action":"setExit","enabled":1}),
    ] {
        assert!(serde_json::from_value::<Request>(value).is_err());
    }
}

#[test]
fn local_mirror_revokes_prior_consent_and_never_starts_a_network_job() {
    let mut s = Session::default();
    let p = Preferences {
        auto_download: true,
        ..Preferences::default()
    };
    s.updater.prefs = Some(p);
    s.updater.exit_grant = true;
    let (_, token) = s.begin_tick(50).unwrap();
    s.updater.mirror(true);
    assert!(token.load(Ordering::Acquire));
    assert!(!s.updater.exit_grant);
    assert!(s.begin_tick(99).is_none());
    assert!(
        s.updater
            .change(
                p,
                Request::SetExit { enabled: true },
                || panic!(),
                |_| panic!()
            )
            .is_err()
    );
    let ticket = s.updater.ticket;
    s.updater.mirror(false);
    assert!(s.updater.ticket > ticket);
    assert!(!s.updater.exit_grant);
    assert!(s.begin_tick(120).is_some());
}

#[test]
fn timer_is_throttled_and_cannot_start_during_another_operation() {
    let mut s = Session::default();
    s.updater.prefs = Some(Preferences::default());
    assert!(s.begin_tick(29).is_none());
    let (_, token) = s.begin_tick(30).unwrap();
    assert!(s.begin_tick(31).is_none());
    s.clear();
    assert!(token.load(Ordering::Acquire));
    assert!(s.updater.background.is_none());
    s.demo = true;
    assert!(s.begin_tick(60).is_none());
    s.demo = false;
    s.current = Some(crate::tests::plan());
    assert!(s.begin_tick(60).is_none());
    s.clear();
    s.read_only_index = Some(crate::tests::tree());
    assert!(s.begin_tick(60).is_none());
    s.clear();
    s.updater.exiting = true;
    assert!(s.begin_tick(60).is_none());
    s.updater.exiting = false;
    s.updater.prefs.as_mut().unwrap().record(now(), false);
    assert!(s.begin_tick(120).is_none());
    s.updater.prefs = Some(Preferences {
        auto_check: false,
        ..Default::default()
    });
    assert!(s.begin_tick(120).is_none());
}

#[test]
fn only_the_two_native_install_routes_can_auto_download_or_install() {
    assert!(can_install("portable"));
    assert!(can_install("windows-installer"));
    for route in ["windows-portable", "apt", "Installer", "", "../portable"] {
        assert!(!can_install(route));
    }
}

#[test]
fn automatic_install_needs_an_explicit_named_confirmation_and_valid_preferences() {
    let token = AtomicBool::new(false);
    for response in [
        MessageDialogResult::Yes,
        MessageDialogResult::Ok,
        MessageDialogResult::No,
        MessageDialogResult::Cancel,
        MessageDialogResult::Custom("Cancel".into()),
    ] {
        assert!(!approved(response, "Install", &token));
    }
    let positive = || MessageDialogResult::Custom("Install".into());
    assert!(approved(positive(), "Install", &token));
    token.store(true, Ordering::Release);
    assert!(!approved(positive(), "Install", &token));

    let mut u = Updater::default();
    let enable = || Request::SetExit { enabled: true };
    let never = |_| panic!("a native installation grant must never be persisted");
    let mut p = Preferences::default();
    assert!(
        u.change(p, enable(), || panic!("automatic download is off"), never)
            .is_err()
    );
    p.auto_download = true;
    u.change(p, enable(), || false, never).unwrap();
    assert!(!u.exit_grant);
    u.change(p, enable(), || true, never).unwrap();
    assert!(u.exit_grant);
    assert!(u.selected(1).is_err());
    assert!(u.take_download().is_none());
    assert!(!u.exit_grant);
}

#[test]
fn switching_channel_revokes_the_grant_and_invalidates_old_tickets() {
    let p = Preferences {
        auto_download: true,
        channel: Channel::Stable,
        last_check: 20,
        next_check: 100,
        ..Default::default()
    };
    let mut u = Updater {
        prefs: Some(p),
        ticket: 7,
        exit_grant: true,
        ..Default::default()
    };
    u.change(
        p,
        Request::SetChannel {
            channel: Channel::Beta,
        },
        || panic!(),
        |saved| {
            assert_eq!(saved.channel, Channel::Beta);
            assert_eq!((saved.last_check, saved.next_check), (0, 0));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(u.ticket, 8);
    assert!(!u.exit_grant);
    u.exit_grant = true;
    let beta = u.prefs.unwrap();
    assert!(
        u.change(
            beta,
            Request::SetAutomatic { enabled: false },
            || panic!(),
            |_| Err("disk full".into())
        )
        .is_err()
    );
    assert_eq!(u.prefs, Some(beta));
    assert!(!u.exit_grant);
    u.reset();
    assert!(u.ticket > 8);
    assert!(u.prefs.is_none());
}
