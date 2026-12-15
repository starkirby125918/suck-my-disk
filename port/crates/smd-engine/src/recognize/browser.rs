//! Discover profiles by fixed in-scope paths. Never use a path or command
//! supplied by a browser profile. Count rows on immutable in-memory snapshots.
use super::*;
use rusqlite::Connection;

pub fn browser_sql(kind: &str) -> Option<Vec<String>> {
    let sql: &[&str] = match kind {
        "chromium_history" => &[
            "DELETE FROM visits WHERE url IN (SELECT id FROM urls WHERE visit_count > 0)",
            "DELETE FROM keyword_search_terms WHERE url_id IN (SELECT id FROM urls WHERE visit_count > 0)",
            "DELETE FROM urls WHERE visit_count > 0",
        ],
        "chromium_downloads" => &[
            "DELETE FROM downloads_url_chains WHERE id IN (SELECT id FROM downloads WHERE start_time > 0)",
            "DELETE FROM downloads WHERE start_time > 0",
        ],
        "chromium_cookies" => {
            &["DELETE FROM cookies WHERE creation_utc > 0 AND length(host_key) > 0"]
        }
        "chromium_forms" => &[
            "DELETE FROM autocomplete WHERE count > 0 AND length(name) > 0",
            "DELETE FROM autofill WHERE count > 0 AND length(name) > 0",
        ],
        "gecko_history" => &[
            "DELETE FROM moz_historyvisits WHERE place_id IN (SELECT id FROM moz_places WHERE visit_count > 0)",
            "DELETE FROM moz_places WHERE visit_count > 0 AND foreign_count = 0 AND NOT EXISTS (SELECT 1 FROM moz_bookmarks WHERE fk = moz_places.id)",
            "UPDATE moz_places SET visit_count = 0, last_visit_date = NULL WHERE visit_count > 0",
        ],
        "gecko_cookies" => &["DELETE FROM moz_cookies WHERE creationTime > 0 AND length(host) > 0"],
        "gecko_forms" => {
            &["DELETE FROM moz_formhistory WHERE timesUsed > 0 AND length(fieldname) > 0"]
        }
        _ => return None,
    };
    Some(sql.iter().map(|s| s.to_string()).collect())
}
const CHROMIUM: &[(&str, &str, &str)] = &[
    (".config/google-chrome", "Google Chrome", "chrome"),
    (".config/google-chrome-beta", "Google Chrome Beta", "chrome"),
    (
        ".config/google-chrome-unstable",
        "Google Chrome Dev",
        "chrome",
    ),
    (".config/chromium", "Chromium", "chromium"),
    (".config/microsoft-edge", "Microsoft Edge", "msedge"),
    (".config/BraveSoftware/Brave-Browser", "Brave", "brave"),
    (".config/vivaldi", "Vivaldi", "vivaldi"),
    (".config/opera", "Opera", "opera"),
    (".config/yandex-browser", "Yandex", "yandex_browser"),
    (
        "AppData/Local/Google/Chrome/User Data",
        "Google Chrome",
        "chrome",
    ),
    (
        "AppData/Local/Google/Chrome Beta/User Data",
        "Google Chrome Beta",
        "chrome",
    ),
    (
        "AppData/Local/Google/Chrome SxS/User Data",
        "Google Chrome Canary",
        "chrome",
    ),
    ("AppData/Local/Chromium/User Data", "Chromium", "chromium"),
    (
        "AppData/Local/Microsoft/Edge/User Data",
        "Microsoft Edge",
        "msedge",
    ),
    (
        "AppData/Local/BraveSoftware/Brave-Browser/User Data",
        "Brave",
        "brave",
    ),
    ("AppData/Local/Vivaldi/User Data", "Vivaldi", "vivaldi"),
    ("AppData/Local/Arc/User Data", "Arc", "arc"),
    (
        "AppData/Roaming/Opera Software/Opera Stable",
        "Opera",
        "opera",
    ),
    (
        "AppData/Local/Yandex/YandexBrowser/User Data",
        "Yandex",
        "browser",
    ),
];
const GECKO: &[(&str, &str, &str)] = &[
    (".mozilla/firefox", "Firefox", "firefox"),
    (".zen", "Zen", "zen"),
    (".librewolf", "LibreWolf", "librewolf"),
    (".waterfox", "Waterfox", "waterfox"),
    (".floorp", "Floorp", "floorp"),
    (
        "AppData/Roaming/Mozilla/Firefox/Profiles",
        "Firefox",
        "firefox",
    ),
    ("AppData/Roaming/zen/Profiles", "Zen", "zen"),
    (
        "AppData/Roaming/LibreWolf/Profiles",
        "LibreWolf",
        "librewolf",
    ),
    ("AppData/Roaming/Waterfox/Profiles", "Waterfox", "waterfox"),
    ("AppData/Roaming/Floorp/Profiles", "Floorp", "floorp"),
];

fn snapshot(ctx: &Context<'_>, db: &Node) -> Option<(Connection, String)> {
    if db.logical > 8 << 20 || db.logical < 100 || db.is_dir || db.incomplete {
        return None;
    }
    for suffix in ["-wal", "-journal", "-shm"] {
        let mut side = db.path.as_os_str().to_owned();
        side.push(suffix);
        if ctx.node(Path::new(&side)).is_some() {
            return None;
        }
    }
    let _gate = crate::browser_db::DB_GATE.lock().ok()?;
    let bytes = ctx.read(db, db.logical as usize)?;
    if bytes.len() != db.logical as usize
        || !bytes.starts_with(b"SQLite format 3\0")
        || bytes[18..20] != [1, 1]
    {
        return None;
    }
    let mut conn = Connection::open_in_memory().ok()?;
    conn.deserialize_read_exact(rusqlite::MAIN_DB, bytes.as_slice(), bytes.len(), true)
        .ok()?;
    conn.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=ON;").ok()?;
    Some((conn, crate::store::digest(&bytes)))
}
fn database_items(ctx: &Context<'_>, profile: &Path, gecko: bool) -> Vec<Item> {
    let types: &[(&str, &[&str])] = if gecko {
        &[
            ("places.sqlite", &["history"]),
            ("cookies.sqlite", &["cookies"]),
            ("formhistory.sqlite", &["forms"]),
        ]
    } else {
        &[
            ("History", &["history", "downloads"]),
            ("Network/Cookies", &["cookies"]),
            ("Cookies", &["cookies"]),
            ("Web Data", &["forms"]),
        ]
    };
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for &(file, kinds) in types {
        let Some(db) = ctx.node(&profile.join(file)) else {
            continue;
        };
        if db.is_dir {
            continue;
        }
        let conn = snapshot(ctx, db);
        for &kind in kinds {
            if !seen.insert(kind) {
                continue;
            }
            let code = format!("{}_{kind}", if gecko { "gecko" } else { "chromium" });
            let records = conn
                .as_ref()
                .and_then(|(conn, _)| crate::browser_db::verified_count(conn, &code).ok());
            if records == Some(0) {
                continue;
            }
            let title = match kind {
                "history" => ctx.t("浏览记录", "Browsing history"),
                "downloads" => ctx.t("下载列表", "Download list"),
                "cookies" => ctx.t("Cookie", "Cookies"),
                _ => ctx.t("表单记录", "Form entries"),
            };
            let mut row = item(
                format!("browser:{kind}:{}", key(profile)),
                title,
                db,
                ctx.t(
                    "仅清除本机记录。请先关闭浏览器。",
                    "Local records only. Close your browser first.",
                ),
            );
            row.bytes = 0;
            row.records = records;
            if records.is_some()
                && ctx.can_act(db)
                && let Some((_, digest)) = &conn
            {
                row.tier = Tier::Erase;
                row.target =
                    Some(serde_json::json!({"browserDatabase":{"schema":code,"digest":digest}}));
                row.action = Action::Erase {
                    db: key(&db.path),
                    sql: browser_sql(&code).expect("fixed browser schema"),
                };
                row.warnings.push(
                    ctx.t(
                        "永久清除，无法从回收站恢复",
                        "Permanently erased. Cannot be restored from the Trash.",
                    )
                    .into(),
                );
                if kind == "cookies" {
                    row.warnings.push(
                        ctx.t("可能需要重新登录", "You may need to sign in again")
                            .into(),
                    );
                }
            } else {
                let (zh, en) = if gecko {
                    (
                        "无法安全核对数据库；请在浏览器自带设置中清理：设置 → 隐私与安全 → 清除浏览数据（Firefox 系），注意关闭同步/退出登录的影响",
                        "Cannot verify this database safely. Use the browser's own controls: Settings → Privacy & Security → Clear browsing data (Firefox family); review sync and sign-out effects first.",
                    )
                } else {
                    (
                        "无法安全核对数据库；请在浏览器自带设置中清理：菜单/设置 → 清除浏览数据（多数 Chromium 系可按 Ctrl+Shift+Delete 打开），注意关闭同步/退出登录的影响",
                        "Cannot verify this database safely. Use the browser's own controls: menu/settings → Clear browsing data (Ctrl+Shift+Delete in most Chromium-family browsers); review sync and sign-out effects first.",
                    )
                };
                row.reason = ctx.t(zh, en).into();
            }
            items.push(row);
        }
    }
    items
}

fn profile_item(
    ctx: &Context<'_>,
    profile: &Node,
    base: &Path,
    title: &str,
    program: &str,
    gecko: bool,
    first: bool,
) -> Option<Thing> {
    let p = &profile.path;
    let mut items = database_items(ctx, p, gecko);
    let (sessions, caches): (&[&str], &[&str]) = if gecko {
        (
            &["sessionstore.jsonlz4", "sessionstore-backups"],
            &["cache2", "startupCache", "shader-cache"],
        )
    } else {
        (
            &[
                "Sessions",
                "Sessions_Encrypted",
                "Last Session",
                "Last Tabs",
                "Current Session",
                "Current Tabs",
            ],
            &[
                "Cache",
                "Code Cache",
                "GPUCache",
                "DawnCache",
                "DawnGraphiteCache",
                "DawnWebGPUCache",
                "Service Worker/CacheStorage",
                "Service Worker/ScriptCache",
            ],
        )
    };
    for (kind, paths) in [("sessions", sessions), ("cache", caches)] {
        let mut files = paths
            .iter()
            .filter_map(|s| ctx.node(&p.join(s)))
            .collect::<Vec<_>>();
        if kind == "cache" && first && !gecko {
            files.extend(
                [
                    "GrShaderCache",
                    "ShaderCache",
                    "GraphiteDawnCache",
                    "GPUPersistentCache",
                ]
                .iter()
                .filter_map(|s| ctx.node(&base.join(s))),
            );
        }
        if kind == "cache"
            && let Ok(relative) = p.strip_prefix(&ctx.index.root)
        {
            for (src, dst) in [
                (".config", ".cache"),
                (".mozilla", ".cache/mozilla"),
                ("AppData/Roaming", "AppData/Local"),
            ] {
                if let Ok(rest) = relative.strip_prefix(src) {
                    let extra = ctx.index.root.join(dst).join(rest);
                    files.extend(caches.iter().filter_map(|s| ctx.node(&extra.join(s))));
                }
            }
        }
        let bytes = files
            .iter()
            .fold(0u64, |sum, n| sum.saturating_add(n.bytes));
        if files.is_empty() || (kind == "cache" && bytes < MB) {
            continue;
        }
        let mut row = Item {
            id: format!("browser:{kind}:{}", key(p)),
            bytes,
            ..Item::default()
        };
        if kind == "cache" {
            row.label = ctx.t("缓存", "Cache").into();
            row.reason = ctx
                .t(
                    "网页缓存，可按需重新下载",
                    "Web content can be downloaded again",
                )
                .into();
            row.restore = Some(
                ctx.t("再次浏览时自动重建", "Rebuilt during browsing")
                    .into(),
            );
        } else {
            row.label = ctx.t("上次打开的标签页", "Last session's tabs").into();
            row.reason = ctx
                .t(
                    "清除后浏览器将无法恢复上次的会话",
                    "The browser will no longer restore these tabs",
                )
                .into();
        }
        if files.iter().all(|n| ctx.can_act(n)) && !profile.incomplete {
            row.tier = if kind == "cache" {
                Tier::Regenerable
            } else {
                Tier::Erase
            };
            row.action = Action::DeleteAll {
                paths: files.iter().map(|n| key(&n.path)).collect(),
            };
        }
        items.push(row);
    }
    if items.is_empty() {
        return None;
    }
    for row in &mut items {
        row.app = Some(program.into());
    }
    let mut thing = thing(
        "browser",
        format!("browser:{}", key(p)),
        format!("{title} · {}", display(p)),
        Some(p),
        profile.bytes,
        items,
    );
    if profile.modified > 0 {
        thing.last_active = Some(iso_time(profile.modified));
    }
    Some(thing)
}

pub(super) fn recognize(ctx: &Context<'_>) -> Vec<Thing> {
    let mut out = Vec::new();
    for (gecko, apps) in [(false, CHROMIUM), (true, GECKO)] {
        for &(relative, title, program) in apps {
            let root = ctx.index.root.join(relative);
            let Some(base) = ctx.node(&root) else {
                continue;
            };
            if !base.is_dir || !ctx.visible(&root) {
                continue;
            }
            let mut profiles = ctx
                .below(&root)
                .filter(|n| {
                    n.is_dir
                        && n.path.parent() == Some(&root)
                        && (gecko
                            || name(&n.path) == "Default"
                            || name(&n.path).starts_with("Profile "))
                })
                .collect::<Vec<_>>();
            if !gecko && ctx.has(&root, "History") {
                profiles = vec![base];
            }
            for (i, profile) in profiles.into_iter().enumerate() {
                if !ctx.visible(&profile.path) {
                    continue;
                }
                if let Some(t) = profile_item(ctx, profile, &root, title, program, gecko, i == 0) {
                    out.push(t);
                }
            }
        }
    }
    order(&mut out);
    out
}
