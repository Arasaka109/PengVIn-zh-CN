use super::*;
use crate::pengvin_menu::console::registry;
use clap::Parser;

#[test]
fn private_socket_serves_the_same_self_description_as_the_cli() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("console");
    let listener = bind(&dir).unwrap();
    let path = socket(&dir).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let queue = Queue::default();
        serve(stream, |request, deadline| {
            let (_, reply) = queue.enqueue(request, deadline);
            assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
            let mut registry = registry();
            observe::register(&mut registry);
            script::register(&mut registry);
            queue.poll(&registry);
            reply.try_recv().unwrap()
        })
        .unwrap();
    });
    let crate::Command::Console(args) =
        crate::Cli::try_parse_from(["pengvin", "console", "list", "--json"])
            .unwrap()
            .command
    else {
        panic!()
    };
    let mut out = Vec::new();
    assert!(execute(&dir, args.words, args.json, &mut out).unwrap());
    server.join().unwrap();
    let reply: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(reply["version"], 1);
    let list = &reply["result"];
    assert_eq!(
        list["settings"]["display.ray_tracing"]["values"],
        serde_json::json!(["on", "off", "custom"])
    );
    for (key, details) in list["settings"].as_object().unwrap() {
        assert!(
            details["min"].is_number()
                || details["values"]
                    .as_array()
                    .is_some_and(|values| !values.is_empty()),
            "missing values for {key}"
        );
    }
    for name in ["measure", "memory", "restart", "watch", "exec"] {
        assert!(
            list["commands"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["alias"] == name)
        );
    }
    let set = list["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["alias"] == "set")
        .unwrap();
    assert_eq!(set["arguments"][0]["type"], "assignment");
    assert_eq!(set["benchmark_safe"], false);
    assert_eq!(set["changes_state"], true);
}

#[test]
fn refuses_a_shared_directory_or_a_file_in_place_of_the_socket() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::set_permissions(dir, Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        bind(dir).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::set_permissions(dir, Permissions::from_mode(0o700)).unwrap();
    let path = socket(dir).unwrap();
    fs::write(&path, "preserve").unwrap();
    assert!(bind(dir).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "preserve");
    fs::remove_file(socket(dir).unwrap()).unwrap();
    drop(bind(dir).unwrap());
    assert!(bind(dir).is_ok());
}

#[test]
fn invalid_or_unterminated_requests_do_not_queue_a_command() {
    for line in [
        b"{}\n".to_vec(),
        b"{\"version\":1,\"command\":\"quit\"}".to_vec(),
        vec![b' '; LIMIT as usize + 1],
    ] {
        let (mut input, server) = UnixStream::pair().unwrap();
        input.write_all(&line).unwrap();
        input.shutdown(std::net::Shutdown::Write).unwrap();
        serve(server, |_, _| panic!("invalid command reached dispatch")).unwrap();
        let reply: Reply = serde_json::from_reader(input).unwrap();
        assert_eq!(reply.error.unwrap().code, "invalid_request");
    }
}

#[test]
fn a_command_expired_in_the_listen_backlog_never_reaches_the_queue() {
    let (mut input, server) = UnixStream::pair().unwrap();
    input
        .write_all(b"{\"version\":1,\"command\":\"quit\",\"deadline_ms\":0}\n")
        .unwrap();
    serve(server, |_, _| panic!("expired command")).unwrap();
    let reply: Reply = serde_json::from_reader(input).unwrap();
    assert_eq!(reply.error.unwrap().code, "timeout");
}

#[test]
fn quit_replies_before_the_process_closes() {
    use std::os::fd::{AsFd, OwnedFd};

    // Run the real close path only in a disposable test process. Its stdin is one
    // end of a private socket pair, never the socket of a running title.
    const NAME: &str = "run::console::tests::quit_replies_before_the_process_closes";
    if std::env::args().any(|arg| arg == "quit-fixture") {
        let stream = UnixStream::from(io::stdin().as_fd().try_clone_to_owned().unwrap());
        let mut registry = registry();
        observe::register(&mut registry);
        script::register(&mut registry);
        let server = SERVER.get_or_init(|| Server {
            registry,
            queue: Queue::default(),
            launch: AtomicBool::new(false),
            working: AtomicBool::new(false),
        });
        std::thread::spawn(move || {
            loop {
                let pending = server.queue.0.lock().unwrap();
                drop(
                    server
                        .queue
                        .1
                        .wait_while(pending, |q| q.is_empty())
                        .unwrap(),
                );
                if server.queue.poll(&server.registry) {
                    // The synthetic timestamps cross a one-second window without a real presenter.
                    let start = pengvin_gpu::frame::monotonic_ns();
                    for id in 0..=100 {
                        pengvin_gpu::frame::PRESENTS.publish(|| {
                            pengvin_core::bench_stats::Present {
                                id,
                                at_ns: start + id * 10_000_000,
                                accepted: true,
                            }
                        });
                    }
                }
            }
        });
        serve(stream, |request, deadline| {
            server.queue.submit(request, deadline)
        })
        .unwrap();
        // The parent holds the peer open. The socket read timeout bounds a broken close.
        let _ = io::stdin().read(&mut [0]);
        panic!("quit did not close the fixture");
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("commands");
    fs::write(&path, "memory\nmeasure 1\nquit\ninvalid\n").unwrap();
    for request in [
        json!({"version":1,"command":"quit"}),
        json!({"version":1,"command":"exec","args":[path]}),
    ] {
        let (mut client, server) = UnixStream::pair().unwrap();
        writeln!(client, "{request}").unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture", "quit-fixture"])
            .stdin(OwnedFd::from(server))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let reply: Reply = serde_json::from_reader(client).unwrap();
        assert!(reply.ok, "{reply:?}");
        if request["command"] == "exec" {
            let results = &reply.result.unwrap()["results"];
            assert_eq!(results.as_array().unwrap().len(), 3);
            assert_eq!(results[0]["kinds"], json!([]));
            assert!(results[0]["vram_bytes"].is_null());
            assert_eq!(results[1]["mean_fps"], 100.0);
        }
    }
}

#[test]
fn watching_settings_streams_after_the_subscription_reply() {
    let (mut client, server) = UnixStream::pair().unwrap();
    let worker = std::thread::spawn(move || {
        let mut registry = registry();
        observe::register(&mut registry);
        let _ = serve(server, |request, _| {
            (registry.begin(request, || panic!()), None)
        });
    });
    client
        .write_all(b"{\"version\":1,\"command\":\"watch\",\"args\":[\"settings\"]}\n")
        .unwrap();
    client.set_read_timeout(Some(WAIT)).unwrap();
    let mut lines = BufReader::new(client).lines();
    let mut next = || {
        serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap()["result"].clone()
    };
    assert_eq!(next()["subscribed"], true);
    // Use a private marker. Parallel menu tests may also be publishing settings.
    changed("test.watch", &Some(toml::Value::Boolean(true)));
    let event = std::iter::from_fn(|| Some(next()))
        .take(256)
        .find(|v| v["key"] == "test.watch");
    assert_eq!(
        event.unwrap(),
        json!({"event":"settings","key":"test.watch","value":true})
    );
    drop(lines);
    changed("test.watch", &None);
    worker.join().unwrap();
}

#[test]
fn deferred_reply_keeps_the_close_guard_until_flushed() {
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .write_all(b"{\"version\":1,\"command\":\"exec\"}\n")
        .unwrap();
    let other = client.try_clone().unwrap();
    struct OnDrop(UnixStream);
    impl Drop for OnDrop {
        fn drop(&mut self) {
            self.0.set_nonblocking(true).unwrap();
            let mut line = String::new();
            BufReader::new(&self.0).read_line(&mut line).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["result"], 42);
        }
    }
    serve(server, |_, _| {
        (
            Dispatch::Later(Box::new(move |context| {
                assert!(!(context.cancelled)());
                context.until_flushed = Some(Box::new(OnDrop(other)));
                Ok(json!(42))
            })),
            None,
        )
    })
    .unwrap();
}

#[test]
fn a_timeout_withdraws_the_command_before_the_next_poll() {
    let queue = Queue::default();
    let request = Request {
        version: VERSION,
        command: "list".into(),
        args: vec![],
    };
    let (_, other) = queue.enqueue(script::parse("list").unwrap(), monotonic() + WAIT);
    let (Dispatch::Now(reply), _) = queue.submit(request, Duration::ZERO) else {
        panic!()
    };
    assert_eq!(reply.error.unwrap().code, "timeout");
    assert!(queue.poll(&registry()));
    let (Dispatch::Now(reply), _) = other.try_recv().unwrap() else {
        panic!()
    };
    assert!(reply.ok);
    assert!(queue.0.lock().unwrap().is_empty());
}

#[test]
fn example_switches_use_registered_keys_and_parsable_config_values() {
    use crate::settings::{Settings, SettingsLayer};
    use pengvin_core::config::Section;
    let examples: toml::Table = include_str!("../../../../../config/console-switches.toml")
        .parse()
        .unwrap();
    let known = crate::pengvin_menu::console::keys();
    for sequence in examples["sequence"].as_array().unwrap() {
        let mut fixed = examples["defaults"].as_table().unwrap().clone();
        if let Some(values) = sequence.get("fixed") {
            fixed.extend(values.as_table().unwrap().clone());
        }
        for row in sequence["states"].as_array().unwrap() {
            let mut values = fixed.clone();
            for (key, value) in sequence["keys"]
                .as_array()
                .unwrap()
                .iter()
                .zip(row.as_array().unwrap())
            {
                values.insert(key.as_str().unwrap().into(), value.clone());
            }
            let mut layer = SettingsLayer::default();
            for (key, value) in values {
                assert!(
                    key == "display.window_system" || known.contains(&key.as_str()),
                    "{key}"
                );
                Settings::set(&mut layer, &key, &value.to_string())
                    .unwrap_or_else(|why| panic!("{key}={value}: {why}"));
            }
        }
    }
}
