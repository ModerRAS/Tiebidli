//! P0 切换验收：草稿、字段、浏览、列表和备份说明。只用临时 SQLite 库。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tiebidli::db::Db;
use tiebidli::{build_router, AppState, Config};
use tower::ServiceExt;

static N: AtomicU64 = AtomicU64::new(4000);

async fn boot() -> (axum::Router, Db) {
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "tiebidli-cutover-{n}-{}.db",
        std::process::id(),
    ));
    let _ = std::fs::remove_file(&path);
    let url = format!(
        "sqlite:{}?mode=rwc",
        path.display().to_string().replace(std::path::MAIN_SEPARATOR, "/")
    );
    let mut cfg = Config::for_test(&url);
    let uploads = path.with_extension("uploads");
    std::fs::create_dir_all(&uploads).expect("uploads");
    cfg.uploads_dir = Some(uploads);
    let themes = path.with_extension("themes");
    let theme_dir = themes.join("default");
    std::fs::create_dir_all(theme_dir.join("assets/css")).expect("theme dir");
    std::fs::write(theme_dir.join("assets/css/style.css"), "/* test */").expect("marker");
    cfg.theme_dir = theme_dir;
    let backups = path.with_extension("backups");
    std::fs::create_dir_all(&backups).expect("backups");
    cfg.backup_dir = backups;
    let db = Db::connect(&url, &cfg.prefix).await.expect("connect");
    for stmt in include_str!("../schema/typecho-1.2-sqlite.sql").split(';') {
        let stmt = stmt.trim();
        if stmt.is_empty() {
            continue;
        }
        sqlx::query(stmt).execute(&db.pool).await.expect("schema");
    }
    seed(&db).await;
    let app = build_router(Arc::new(AppState::new(db.clone(), cfg)));
    (app, db)
}

async fn seed(db: &Db) {
    sqlx::query(
        r#"INSERT INTO "typecho_users"
        ("uid","name","password","mail","url","screenName","created","activated","logged","group","authCode")
        VALUES (1, 'admin', 'x', 'admin@example.com', 'https://example.com', '站长', 1600000000, 1, 0, 'administrator', NULL)"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let stored = tiebidli::auth::md5_hex(b"adminpass");
    sqlx::query(r#"UPDATE "typecho_users" SET password = ? WHERE uid = 1"#)
        .bind(stored)
        .execute(&db.pool)
        .await
        .unwrap();
    insert_content(db, 10, "原文A", "post-a", 1_700_000_000, "旧版", "post", "publish", 0).await;
    insert_content(db, 6, "关于", "about", 1_700_000_000, "关于本站", "page", "publish", 0).await;
    sqlx::query(
        r#"INSERT INTO "typecho_comments"
        ("coid","cid","created","author","authorId","ownerId","mail","url","ip","agent","text","type","status","parent")
        VALUES (1, 10, 1700000100, '读者', 0, 1, 'a@example.com', '', '127.0.0.1', '', '一条评论', 'comment', 'approved', 0)"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(r#"UPDATE "typecho_contents" SET commentsNum = 1 WHERE cid = 10"#)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        r#"INSERT INTO "typecho_metas"
        ("mid","name","slug","type","description","count","order","parent")
        VALUES (1, '随笔', 'notes', 'category', '', 1, 0, 0),
               (2, '标签甲', 'tag-a', 'tag', '', 1, 0, 0)"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "typecho_relationships" ("cid","mid") VALUES (10, 1), (10, 2)"#)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        r#"INSERT INTO "typecho_fields" ("cid","name","type","str_value","int_value","float_value")
        VALUES (10, 'cover', 'str', '封面', 0, 0),
               (10, 'payload', 'json', '{"label":"old"}', 0, 0),
               (10, 'score', 'int', NULL, 7, 0),
               (10, 'ratio', 'float', NULL, 0, 1.5)"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    insert_content(
        db,
        80,
        "配图",
        "cover-img",
        1_700_000_000,
        r#"a:2:{s:4:"name";s:8:"a.png";s:4:"path";s:16:"usr/uploads/a.png";}"#,
        "attachment",
        "publish",
        10,
    )
    .await;
    for (name, value) in [
        ("title", "测试博客"),
        ("description", "描述"),
        ("siteUrl", "http://test.local"),
        ("pageSize", "5"),
        ("timezone", "0"),
        ("frontPage", "recent"),
        ("rewrite", "1"),
        ("secret", "test-secret"),
    ] {
        sqlx::query(r#"INSERT INTO "typecho_options" ("name","user","value") VALUES (?, 0, ?)"#)
            .bind(name)
            .bind(value)
            .execute(&db.pool)
            .await
            .unwrap();
    }
}

async fn insert_content(
    db: &Db,
    cid: i64,
    title: &str,
    slug: &str,
    created: i64,
    text: &str,
    kind: &str,
    status: &str,
    parent: i64,
) {
    sqlx::query(
        r#"INSERT INTO "typecho_contents"
        ("cid","title","slug","created","modified","text","order","authorId","template","type","status","password","commentsNum","allowComment","allowPing","allowFeed","parent")
        VALUES (?, ?, ?, ?, ?, ?, 0, 1, NULL, ?, ?, '', 0, '1', '1', '1', ?)"#,
    )
    .bind(cid)
    .bind(title)
    .bind(slug)
    .bind(created)
    .bind(created)
    .bind(text)
    .bind(kind)
    .bind(status)
    .bind(parent)
    .execute(&db.pool)
    .await
    .unwrap();
}

async fn call(app: &axum::Router, req: Request<Body>) -> (StatusCode, String, axum::http::HeaderMap) {
    let res = app.clone().oneshot(req).await.expect("oneshot");
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned(), headers)
}

async fn get(app: &axum::Router, path: &str) -> (StatusCode, String) {
    let (status, body, _) = call(app, Request::builder().uri(path).body(Body::empty()).unwrap()).await;
    (status, body)
}

async fn auth_code(db: &Db) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(r#"SELECT authCode FROM "typecho_users" WHERE uid = 1"#)
        .fetch_optional(&db.pool)
        .await
        .unwrap()
        .flatten()
        .filter(|s| !s.is_empty())
}

async fn sign_action(db: &Db, path: &str) -> (String, &'static str) {
    let referer = "http://test.local/admin/index.php";
    let code = auth_code(db).await;
    let token = tiebidli::auth::security_token("test-secret", code.as_deref().map(|c| (c, 1)), referer);
    let path = if path.contains('?') {
        format!("{path}&_={token}")
    } else {
        format!("{path}?_={token}")
    };
    (path, referer)
}

async fn login(app: &axum::Router) -> String {
    let referer = "http://test.local/admin/login.php";
    let token = tiebidli::auth::security_token("test-secret", None, referer);
    let (status, _, headers) = call(
        app,
        Request::builder()
            .method("POST")
            .uri(format!("/index.php/action/login?_={token}"))
            .header("content-type", "application/x-www-form-urlencoded")
            .header("referer", referer)
            .body(Body::from("name=admin&password=adminpass"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or(v).to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

async fn authed(
    app: &axum::Router,
    db: &Db,
    method: &str,
    path: &str,
    cookie: &str,
    form: &str,
) -> (StatusCode, String, axum::http::HeaderMap) {
    let (path, referer) = sign_action(db, path).await;
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", cookie)
        .header("referer", referer);
    if method == "POST" {
        b = b.header("content-type", "application/x-www-form-urlencoded");
    }
    let body = if method == "POST" {
        Body::from(form.to_string())
    } else {
        Body::empty()
    };
    call(app, b.body(body).unwrap()).await
}

fn enc(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

async fn scalar_text(db: &Db, sql: &str) -> String {
    sqlx::query_scalar::<_, String>(sql)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

async fn schema_dump(db: &Db) -> String {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    format!("{rows:?}")
}

fn ids_in(html: &str, prefix: &str) -> Vec<i64> {
    let needle = format!("id=\"{prefix}");
    let mut ids = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find(&needle) {
        let after = &rest[at + needle.len()..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(id) = digits.parse() {
            ids.push(id);
        }
        rest = after;
    }
    ids
}

async fn scalar_i64(db: &Db, sql: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn draft_revision_keeps_published_post() {
    let (app, db) = boot().await;
    let cookie = login(&app).await;
    let (status, body, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=10",
        &cookie,
        &format!(
            "title={}&slug=post-a&text={}&do=save&visibility=publish&allowComment=1&allowPing=1&allowFeed=1&category[]=1&tags={}",
            enc("原文A"),
            enc("新版"),
            enc("标签甲")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    let (status, public) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK, "{public}");
    assert!(public.contains("旧版"), "{public}");
    assert!(!public.contains("新版"), "{public}");
    assert_eq!(
        scalar_text(&db, r#"SELECT text FROM "typecho_contents" WHERE cid = 10"#).await,
        "旧版"
    );
    let drafts = scalar_i64(
        &db,
        r#"SELECT COUNT(*) FROM "typecho_contents" WHERE parent = 10 AND type = 'post_draft'"#,
    )
    .await;
    assert_eq!(drafts, 1);
    let revision: i64 = sqlx::query_scalar(
        r#"SELECT cid FROM "typecho_contents" WHERE parent = 10 AND type = 'post_draft'"#,
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let slug = scalar_text(
        &db,
        &format!(r#"SELECT slug FROM "typecho_contents" WHERE cid = {revision}"#),
    )
    .await;
    assert!(slug.starts_with('@'), "{slug}");

    let (status, body, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=10",
        &cookie,
        &format!(
            "title={}&slug=post-a&text={}&do=save&visibility=publish&allowComment=1&allowPing=1&allowFeed=1",
            enc("原文A"),
            enc("新版二")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    let drafts = scalar_i64(
        &db,
        r#"SELECT COUNT(*) FROM "typecho_contents" WHERE parent = 10 AND type = 'post_draft'"#,
    )
    .await;
    assert_eq!(drafts, 1);

    let (status, editor, _) = authed(&app, &db, "GET", "/admin/write-post.php?cid=10", &cookie, "").await;
    assert_eq!(status, StatusCode::OK, "{editor}");
    assert!(editor.contains("新版二"), "{editor}");
    assert!(editor.contains("name=\"cid\" value=\"10\""), "{editor}");

    let (status, _, headers) = authed(
        &app,
        &db,
        "GET",
        &format!("/admin/write-post.php?cid={revision}"),
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let loc = headers.get("location").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(loc.contains("cid=10"), "{loc}");

    let (status, body, _) = authed(
        &app,
        &db,
        "GET",
        "/action/contents-post-edit?do=deleteDraft&cid=10",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    let (status, body, _) = authed(
        &app,
        &db,
        "GET",
        "/action/contents-post-edit?do=deleteDraft&cid=10",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    assert_eq!(
        scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_contents" WHERE cid = 10"#).await,
        1
    );
    assert_eq!(
        scalar_i64(
            &db,
            r#"SELECT parent FROM "typecho_contents" WHERE cid = 80"#
        )
        .await,
        10
    );
    let (status, public) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK, "{public}");
    assert!(public.contains("旧版"), "{public}");

    let (status, _, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=10",
        &cookie,
        &format!(
            "title={}&slug=post-a&text={}&do=save&visibility=publish",
            enc("原文A"),
            enc("再存一版")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let revision: i64 = sqlx::query_scalar(
        r#"SELECT cid FROM "typecho_contents" WHERE parent = 10 AND type = 'post_draft'"#,
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let (status, body, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?do=delete",
        &cookie,
        &format!("cid[]={revision}"),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    assert_eq!(
        scalar_i64(
            &db,
            &format!(r#"SELECT COUNT(*) FROM "typecho_contents" WHERE cid = {revision}"#),
        )
        .await,
        0
    );
    assert_eq!(
        scalar_text(&db, r#"SELECT text FROM "typecho_contents" WHERE cid = 10"#).await,
        "旧版"
    );
}

#[tokio::test]
async fn publish_revision_keeps_cid_and_standalone_draft() {
    let (app, db) = boot().await;
    let cookie = login(&app).await;
    let (status, _, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=10",
        &cookie,
        &format!(
            "title={}&slug=post-a&text={}&do=save&visibility=publish&category[]=1&tags={}",
            enc("原文A"),
            enc("新版"),
            enc("标签甲")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let (status, _, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=10",
        &cookie,
        &format!(
            "title={}&slug=post-a&text={}&do=publish&visibility=publish&category[]=1&tags={}",
            enc("原文A"),
            enc("新版"),
            enc("标签甲")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let (status, public) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK, "{public}");
    assert!(public.contains("新版"), "{public}");
    assert_eq!(
        scalar_i64(
            &db,
            r#"SELECT COUNT(*) FROM "typecho_contents" WHERE type = 'post_draft'"#
        )
        .await,
        0
    );
    assert_eq!(
        scalar_i64(&db, r#"SELECT commentsNum FROM "typecho_contents" WHERE cid = 10"#).await,
        1
    );

    let (status, _, headers) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit",
        &cookie,
        &format!("title={}&slug=draft-c&text={}&do=save", enc("独立草稿"), enc("草稿正文")),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let loc = headers.get("location").and_then(|v| v.to_str().ok()).unwrap_or("");
    let cid: i64 = loc.rsplit("cid=").next().unwrap().parse().unwrap();
    let (status, public) = get(&app, &format!("/archives/{cid}/")).await;
    assert_ne!(status, StatusCode::OK, "{public}");
    let (status, _, _) = authed(
        &app,
        &db,
        "POST",
        &format!("/action/contents-post-edit?cid={cid}"),
        &cookie,
        &format!(
            "title={}&slug=draft-c&text={}&do=publish&visibility=publish&date=1700000300",
            enc("独立草稿"),
            enc("草稿正文")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let kind = scalar_text(
        &db,
        &format!(r#"SELECT type FROM "typecho_contents" WHERE cid = {cid}"#),
    )
    .await;
    assert_eq!(kind, "post");
    let (status, public) = get(&app, &format!("/archives/{cid}/")).await;
    assert_eq!(status, StatusCode::OK, "{public}");

    insert_content(&db, 42, "本地草稿", "local-draft", 1_700_000_100, "旧草稿", "post", "draft", 0).await;
    let (status, public) = get(&app, "/archives/42/").await;
    assert_ne!(status, StatusCode::OK, "{public}");
    let (status, _, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=42",
        &cookie,
        "title=local&slug=local-draft&text=old&do=publish&visibility=publish&date=1700000100",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let (status, public) = get(&app, "/archives/42/").await;
    assert_eq!(status, StatusCode::OK, "{public}");

    let (status, _, headers) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-page-edit",
        &cookie,
        &format!("title={}&slug=page-c&text={}&do=save", enc("独立页面草稿"), enc("页面草稿")),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let loc = headers.get("location").and_then(|v| v.to_str().ok()).unwrap_or("");
    let page_cid: i64 = loc.rsplit("cid=").next().unwrap().parse().unwrap();
    let (status, public) = get(&app, "/page-c.html").await;
    assert_ne!(status, StatusCode::OK, "{public}");
    let (status, _, _) = authed(
        &app,
        &db,
        "POST",
        &format!("/action/contents-page-edit?cid={page_cid}"),
        &cookie,
        &format!(
            "title={}&slug=page-c&text={}&do=publish&visibility=publish&date=1700000400",
            enc("独立页面草稿"),
            enc("页面草稿")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        scalar_text(
            &db,
            &format!(r#"SELECT type FROM "typecho_contents" WHERE cid = {page_cid}"#),
        )
        .await,
        "page"
    );
    let (status, public) = get(&app, "/page-c.html").await;
    assert_eq!(status, StatusCode::OK, "{public}");
    assert!(public.contains("页面草稿"), "{public}");
}

#[tokio::test]
async fn hidden_and_page_drafts_follow_same_rules() {
    let (app, db) = boot().await;
    insert_content(&db, 11, "隐藏文", "hidden-a", 1_700_000_200, "隐藏旧版", "post", "hidden", 0).await;
    insert_content(&db, 12, "定时文", "future-a", 4_000_000_000, "定时旧版", "post", "publish", 0).await;
    let cookie = login(&app).await;
    for (cid, text) in [(11, "隐藏新版"), (12, "定时新版"), (6, "页面新版")] {
        let path = if cid == 6 {
            format!("/action/contents-page-edit?cid={cid}")
        } else {
            format!("/action/contents-post-edit?cid={cid}")
        };
        let (status, body, _) = authed(
            &app,
            &db,
            "POST",
            &path,
            &cookie,
            &format!("title=keep&slug=keep-{cid}&text={}&do=save&visibility=publish", enc(text)),
        )
        .await;
        assert_eq!(status, StatusCode::FOUND, "{body}");
    }
    assert_eq!(
        scalar_text(&db, r#"SELECT status FROM "typecho_contents" WHERE cid = 11"#).await,
        "hidden"
    );
    assert_eq!(
        scalar_text(&db, r#"SELECT text FROM "typecho_contents" WHERE cid = 11"#).await,
        "隐藏旧版"
    );
    assert_eq!(
        scalar_i64(&db, r#"SELECT created FROM "typecho_contents" WHERE cid = 12"#).await,
        4_000_000_000
    );
    let (status, body) = get(&app, "/archives/12/").await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(
        scalar_text(&db, r#"SELECT text FROM "typecho_contents" WHERE cid = 6"#).await,
        "关于本站"
    );
    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/contents-page-edit?do=deleteDraft&cid=6",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        scalar_text(&db, r#"SELECT text FROM "typecho_contents" WHERE cid = 6"#).await,
        "关于本站"
    );
}

#[tokio::test]
async fn fields_keep_json_and_roll_back() {
    let (app, db) = boot().await;
    let cookie = login(&app).await;
    let (status, body, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=10",
        &cookie,
        &format!(
            "title={}&slug=post-a&text={}&do=publish&visibility=publish&category[]=1&tags={}",
            enc("只改标题"),
            enc("旧版"),
            enc("标签甲")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    assert_eq!(
        scalar_text(
            &db,
            r#"SELECT str_value FROM "typecho_fields" WHERE cid = 10 AND name = 'cover'"#
        )
        .await,
        "封面"
    );
    assert_eq!(
        scalar_i64(&db, r#"SELECT parent FROM "typecho_contents" WHERE cid = 80"#).await,
        10
    );

    let json_form = format!(
        "title={}&slug=post-a&text={}&do=publish&visibility=publish&fieldNames[]=payload&fieldTypes[]=json&fieldValues[]={}&fieldLoaded[]=payload",
        enc("只改标题"),
        enc("旧版"),
        enc(r#"{"label":"old"}"#)
    );
    for _ in 0..2 {
        let (status, body, _) = authed(
            &app,
            &db,
            "POST",
            "/action/contents-post-edit?cid=10",
            &cookie,
            &json_form,
        )
        .await;
        assert_eq!(status, StatusCode::FOUND, "{body}");
    }
    assert_eq!(
        scalar_text(
            &db,
            r#"SELECT str_value FROM "typecho_fields" WHERE cid = 10 AND name = 'payload'"#
        )
        .await,
        r#"{"label":"old"}"#
    );
    assert_eq!(
        scalar_text(
            &db,
            r#"SELECT str_value FROM "typecho_fields" WHERE cid = 10 AND name = 'cover'"#
        )
        .await,
        "封面"
    );

    let (status, editor, _) = authed(&app, &db, "GET", "/admin/write-post.php?cid=10", &cookie, "").await;
    assert_eq!(status, StatusCode::OK, "{editor}");
    assert!(editor.contains(r#"{"label":"old"}"#) || editor.contains("{&quot;label&quot;:&quot;old&quot;}"), "{editor}");

    let (status, body, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=10",
        &cookie,
        &format!(
            "title={}&slug=post-a&text={}&do=publish&visibility=publish&fieldLoaded[]=cover&fieldLoaded[]=payload&fieldLoaded[]=score&fieldLoaded[]=ratio",
            enc("只改标题"),
            enc("旧版")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    assert_eq!(
        scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_fields" WHERE cid = 10"#).await,
        0
    );

    sqlx::query(
        r#"INSERT INTO "typecho_fields" ("cid","name","type","str_value","int_value","float_value")
        VALUES (10, 'cover', 'str', '封面', 0, 0)"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"CREATE TRIGGER fail_field BEFORE INSERT ON "typecho_fields"
        BEGIN SELECT RAISE(ABORT, 'fail'); END"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let before = scalar_text(&db, r#"SELECT title FROM "typecho_contents" WHERE cid = 10"#).await;
    let (status, body, _) = authed(
        &app,
        &db,
        "POST",
        "/action/contents-post-edit?cid=10",
        &cookie,
        &format!(
            "title={}&slug=post-a&text={}&do=publish&visibility=publish&fieldNames[]=extra&fieldTypes[]=str&fieldValues[]=x&fieldLoaded[]=cover",
            enc("不该留下"),
            enc("旧版")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(
        scalar_text(&db, r#"SELECT title FROM "typecho_contents" WHERE cid = 10"#).await,
        before
    );
    assert_eq!(
        scalar_text(
            &db,
            r#"SELECT str_value FROM "typecho_fields" WHERE cid = 10 AND name = 'cover'"#
        )
        .await,
        "封面"
    );
}

#[tokio::test]
async fn browsing_does_not_change_schema_until_access() {
    let (app, db) = boot().await;
    let schema_before = schema_dump(&db).await;
    for path in ["/", "/archives/10/", "/about.html", "/archives/", "/feed/", "/no-such-page"] {
        let (status, body) = get(&app, path).await;
        assert!(status == StatusCode::OK || status == StatusCode::NOT_FOUND, "{path} {status} {body}");
    }
    let (status, body) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let probe: Result<Option<i64>, _> =
        sqlx::query_scalar(r#"SELECT views FROM "typecho_contents" WHERE cid = 10"#)
            .fetch_optional(&db.pool)
            .await;
    assert!(probe.is_err());
    assert!(!tiebidli::access::table_exists(&db).await);
    assert_eq!(schema_dump(&db).await, schema_before);

    sqlx::query(r#"ALTER TABLE "typecho_contents" ADD COLUMN views INTEGER DEFAULT 0"#)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(r#"UPDATE "typecho_contents" SET views = 4 WHERE cid = 10"#)
        .execute(&db.pool)
        .await
        .unwrap();
    let (status, _) = get(&app, "/").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        scalar_i64(&db, r#"SELECT views FROM "typecho_contents" WHERE cid = 10"#).await,
        4
    );

    let cookie = login(&app).await;
    let (status, plugins, _) = authed(&app, &db, "GET", "/admin/plugins.php", &cookie, "").await;
    assert_eq!(status, StatusCode::OK, "{plugins}");
    assert!(plugins.contains("contents.views"), "{plugins}");
    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/plugins-edit?activate=Access",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);

    let (status, _, headers) = call(
        &app,
        Request::builder()
            .uri("/archives/10/")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let views_cookie = headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or(v).to_string())
        .collect::<Vec<_>>()
        .join("; ");
    let after_first = scalar_i64(&db, r#"SELECT views FROM "typecho_contents" WHERE cid = 10"#).await;
    assert_eq!(after_first, 5);
    let (status, _, _) = call(
        &app,
        Request::builder()
            .uri("/archives/10/")
            .header("cookie", views_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        scalar_i64(&db, r#"SELECT views FROM "typecho_contents" WHERE cid = 10"#).await,
        5
    );

    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/plugins-edit?deactivate=Access",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let (status, _) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        scalar_i64(&db, r#"SELECT views FROM "typecho_contents" WHERE cid = 10"#).await,
        5
    );
}

#[tokio::test]
async fn access_missing_schema_still_serves_and_drop_follows_isdrop() {
    let (app, db) = boot().await;
    let cookie = login(&app).await;
    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/plugins-edit?activate=Access",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    sqlx::query(r#"DROP TABLE "typecho_access_log""#)
        .execute(&db.pool)
        .await
        .unwrap();
    let (status, body) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!tiebidli::access::table_exists(&db).await);
    let (status, console, _) = authed(&app, &db, "GET", "/admin/access-console.php", &cookie, "").await;
    assert_eq!(status, StatusCode::OK, "{console}");
    assert!(console.contains("缺少"), "{console}");
    assert!(!tiebidli::access::table_exists(&db).await);

    sqlx::query(
        r#"INSERT INTO "typecho_options" ("name","user","value") VALUES ('plugin:Access', 0, ?)
           ON CONFLICT(name, user) DO UPDATE SET value = excluded.value"#,
    )
    .bind(tiebidli::phpval::serialize_string_map(&[
        ("isDrop", tiebidli::phpval::PhpValue::String("1".into())),
    ]))
    .execute(&db.pool)
    .await
    .unwrap();
    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/plugins-edit?deactivate=Access",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    assert!(tiebidli::access::views_column_exists(&db).await);

    let (app, db) = boot().await;
    let cookie = login(&app).await;
    sqlx::query(r#"CREATE VIEW "typecho_access_log" AS SELECT 1 AS id"#)
        .execute(&db.pool)
        .await
        .unwrap();
    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/plugins-edit?activate=Access",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let plugins = scalar_text(
        &db,
        r#"SELECT COALESCE((SELECT value FROM "typecho_options" WHERE name = 'plugins' AND user = 0), '')"#,
    )
    .await;
    assert!(!plugins.contains("Access"), "{plugins}");
    assert!(!tiebidli::access::views_column_exists(&db).await);

    let (app, db) = boot().await;
    let cookie = login(&app).await;
    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/plugins-edit?activate=Access",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    sqlx::query(r#"UPDATE "typecho_contents" SET views = 6 WHERE cid = 10"#)
        .execute(&db.pool)
        .await
        .unwrap();
    let (status, _, _) = authed(
        &app,
        &db,
        "POST",
        "/action/plugins-edit?config=Access",
        &cookie,
        "pageSize=10&isDrop=0&writeType=0&canAnalytize=1",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/plugins-edit?deactivate=Access",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    assert!(!tiebidli::access::table_exists(&db).await);
    assert_eq!(
        scalar_i64(&db, r#"SELECT views FROM "typecho_contents" WHERE cid = 10"#).await,
        6
    );
    let (status, _) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        scalar_i64(&db, r#"SELECT views FROM "typecho_contents" WHERE cid = 10"#).await,
        6
    );
}

#[tokio::test]
async fn access_partial_log_schema_refuses_activation() {
    let (app, db) = boot().await;
    let cookie = login(&app).await;
    // 既有半残日志表：索引会用到的列都在、缺 ua 等写入列。
    sqlx::query(
        r#"CREATE TABLE "typecho_access_log" (
            "id" INTEGER PRIMARY KEY AUTOINCREMENT, "time" INTEGER, "path" TEXT,
            "content_id" INTEGER, "meta_id" INTEGER, "url" TEXT, "ip" INTEGER
        )"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let missing = tiebidli::access::missing_columns(&db).await;
    assert!(missing.contains(&"ua"), "{missing:?}");
    assert!(tiebidli::access::ensure_table(&db).await.is_err());
    let (status, _, _) = authed(
        &app,
        &db,
        "GET",
        "/action/plugins-edit?activate=Access",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let plugins: Option<String> =
        sqlx::query_scalar(r#"SELECT value FROM "typecho_options" WHERE name = 'plugins'"#)
            .fetch_optional(&db.pool)
            .await
            .unwrap()
            .flatten();
    assert!(
        !plugins.as_deref().unwrap_or("").contains("Access"),
        "Access 不应在结构不完整时标记为已启用: {plugins:?}"
    );
    // 读者仍能打开文章，且请求不会偷偷修表。
    let (status, body) = get(&app, "/archives/10/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(tiebidli::access::missing_columns(&db).await.len(), missing.len());
}

#[tokio::test]
async fn save_editor_rejects_foreign_attachment_and_rolls_back() {
    let (_app, db) = boot().await;
    sqlx::query(
        r#"INSERT INTO "typecho_contents"
        ("cid","title","slug","created","modified","text","order","authorId","template","type","status","password","commentsNum","allowComment","allowPing","allowFeed","parent")
        VALUES (77, '外人的图', 'foreign-att', 1700000000, 1700000000, 'x', 0, 1, NULL, 'attachment', 'publish', '', 0, '1', '1', '1', 0)"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let before = scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_contents""#).await;
    let save = tiebidli::write::EditorSave {
        input: tiebidli::write::ContentInput {
            cid: None,
            title: "偷挂附件的文章".into(),
            slug: "steal-att".into(),
            text: "正文".into(),
            created: 1_700_000_000,
            kind: "post".into(),
            status: "publish".into(),
            password: String::new(),
            allow_comment: true,
            allow_ping: true,
            allow_feed: true,
            author_id: 2,
            parent: 0,
            sort_order: 0,
            categories: Vec::new(),
            tags: Vec::new(),
        },
        fields: None,
        attachments: Some(vec![77]),
        attachment_parent: 0,
        delete_revision_of: None,
        actor_uid: 2,
        actor_is_editor: false,
    };
    assert!(db.save_editor(&save).await.is_err());
    assert_eq!(
        scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_contents""#).await,
        before,
        "失败事务应回滚新建文章"
    );
    assert_eq!(
        scalar_i64(&db, r#"SELECT parent FROM "typecho_contents" WHERE cid = 77"#).await,
        0,
        "他人的附件 parent 不应被改动"
    );
}

#[tokio::test]
async fn lists_find_records_beyond_old_caps() {
    let (app, db) = boot().await;
    insert_content(&db, 100, "很早的文章", "old-post", 1_600_000_000, "旧正文", "post", "publish", 0).await;
    for i in 0..501 {
        insert_content(
            &db,
            1000 + i,
            &format!("新文章{i}"),
            &format!("new-post-{i}"),
            1_800_000_000 + i,
            "正文",
            "post",
            "publish",
            0,
        )
        .await;
    }
    sqlx::query(
        r#"INSERT INTO "typecho_comments"
        ("coid","cid","created","author","authorId","ownerId","mail","url","ip","agent","text","type","status","parent")
        VALUES (50, 100, 1600000100, '早年读者', 0, 1, 'b@example.com', '', '127.0.0.1', '', '早年评论', 'comment', 'approved', 0)"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    for i in 0..501 {
        sqlx::query(
            r#"INSERT INTO "typecho_comments"
            ("coid","cid","created","author","authorId","ownerId","mail","url","ip","agent","text","type","status","parent")
            VALUES (?, 10, ?, '后来', 0, 1, 'c@example.com', '', '127.0.0.1', '', '后来评论', 'comment', 'approved', 0)"#,
        )
        .bind(1000 + i)
        .bind(1_800_000_000 + i)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    insert_content(&db, 90, "很早的文件", "old-file", 1_600_000_000, "file", "attachment", "publish", 0).await;
    for i in 0..301 {
        insert_content(
            &db,
            2000 + i,
            &format!("新文件{i}"),
            &format!("new-file-{i}"),
            1_800_000_000 + i,
            "file",
            "attachment",
            "publish",
            0,
        )
        .await;
    }
    let cookie = login(&app).await;
    let (status, body, _) = authed(
        &app,
        &db,
        "GET",
        &format!("/admin/manage-posts.php?__typecho_all_posts=on&keywords={}", enc("很早的文章")),
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("很早的文章"), "{body}");

    let (status, body, _) = authed(
        &app,
        &db,
        "GET",
        &format!("/admin/manage-comments.php?keywords={}", enc("早年评论")),
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("早年评论"), "{body}");
    assert!(body.contains("很早的文章"), "{body}");

    let (status, body, _) = authed(
        &app,
        &db,
        "GET",
        &format!("/admin/manage-medias.php?keywords={}", enc("很早的文件")),
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("很早的文件"), "{body}");

    let (status, page1, _) = authed(
        &app,
        &db,
        "GET",
        "/admin/manage-posts.php?__typecho_all_posts=on&page=1",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page1}");
    let (status, page2, _) = authed(
        &app,
        &db,
        "GET",
        "/admin/manage-posts.php?__typecho_all_posts=on&page=2",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page2}");
    let first = ids_in(&page1, "post-");
    let second = ids_in(&page2, "post-");
    assert_eq!(first.len(), 20, "{page1}");
    assert_eq!(second.len(), 20, "{page2}");
    assert!(first.iter().all(|id| !second.contains(id)), "{first:?} {second:?}");

    let (status, filtered, _) = authed(
        &app,
        &db,
        "GET",
        "/admin/manage-posts.php?__typecho_all_posts=on&category=1",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(ids_in(&filtered, "post-"), vec![10]);
    assert!(filtered.contains("page=2") == false, "{filtered}");

    insert_content(&db, 3001, "同秒甲", "same-a", 1_900_000_000, "正文", "post", "publish", 0).await;
    insert_content(&db, 3002, "同秒乙", "same-b", 1_900_000_000, "正文", "post", "publish", 0).await;
    let mut seen = Vec::new();
    for page in 1..40 {
        let (status, body, _) = authed(
            &app,
            &db,
            "GET",
            &format!("/admin/manage-posts.php?__typecho_all_posts=on&page={page}"),
            &cookie,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let ids = ids_in(&body, "post-");
        if ids.is_empty() || ids.iter().any(|id| seen.contains(id)) {
            break;
        }
        for id in ids {
            seen.push(id);
        }
    }
    assert_eq!(seen.len(), 505, "{seen:?}");
    assert!(seen.contains(&10) && seen.contains(&100) && seen.contains(&1500));
    assert!(seen.contains(&3001) && seen.contains(&3002));
    let pos_b = seen.iter().position(|id| *id == 3002).unwrap();
    let pos_a = seen.iter().position(|id| *id == 3001).unwrap();
    assert!(pos_b < pos_a);

    let (status, comments1, _) = authed(
        &app,
        &db,
        "GET",
        "/admin/manage-comments.php?page=1",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{comments1}");
    let (status, comments2, _) = authed(
        &app,
        &db,
        "GET",
        "/admin/manage-comments.php?page=2",
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{comments2}");
    let c1 = ids_in(&comments1, "comment-");
    let c2 = ids_in(&comments2, "comment-");
    assert_eq!(c1.len(), 20);
    assert!(c1.iter().all(|id| !c2.contains(id)));

    let (status, files1, _) = authed(&app, &db, "GET", "/admin/manage-medias.php?page=1", &cookie, "").await;
    assert_eq!(status, StatusCode::OK, "{files1}");
    let (status, files2, _) = authed(&app, &db, "GET", "/admin/manage-medias.php?page=2", &cookie, "").await;
    assert_eq!(status, StatusCode::OK, "{files2}");
    let f1 = ids_in(&files1, "attachment-");
    let f2 = ids_in(&files2, "attachment-");
    assert_eq!(f1.len(), 20);
    assert!(f1.iter().all(|id| !f2.contains(id)));

    insert_content(&db, 50, "很早的页面", "old-page", 1_600_000_000, "旧页面", "page", "publish", 0).await;
    for i in 0..501 {
        insert_content(
            &db,
            4000 + i,
            &format!("新页面{i}"),
            &format!("new-page-{i}"),
            1_800_000_000 + i,
            "页面",
            "page",
            "publish",
            0,
        )
        .await;
    }
    let (status, pages, _) = authed(
        &app,
        &db,
        "GET",
        &format!("/admin/manage-pages.php?keywords={}", enc("很早的页面")),
        &cookie,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pages}");
    assert!(pages.contains("很早的页面"), "{pages}");
}

#[tokio::test]
async fn xmlrpc_partial_update_and_revision_publish_preserve_original_fields() {
    let (app, db) = boot().await;
    let rpc = |cid: i64, fields: &str| {
        format!(
            r#"<?xml version="1.0"?><methodCall><methodName>metaWeblog.editPost</methodName><params>
            <param><value><int>{cid}</int></value></param>
            <param><value><string>admin</string></value></param>
            <param><value><string>adminpass</string></value></param>
            <param><value><struct>{fields}</struct></value></param>
            <param><value><boolean>1</boolean></value></param>
            </params></methodCall>"#
        )
    };
    // 普通部分更新：只改状态，不应清空标题、正文、slug。
    let (status, body, _) = call(
        &app,
        Request::builder()
            .method("POST")
            .uri("/action/xmlrpc")
            .header("content-type", "text/xml")
            .body(Body::from(rpc(
                10,
                "<member><name>post_status</name><value><string>publish</string></value></member>",
            )))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("<fault>"), "{body}");
    assert_eq!(scalar_text(&db, r#"SELECT title FROM "typecho_contents" WHERE cid = 10"#).await, "原文A");
    assert_eq!(scalar_text(&db, r#"SELECT slug FROM "typecho_contents" WHERE cid = 10"#).await, "post-a");
    assert_eq!(scalar_text(&db, r#"SELECT text FROM "typecho_contents" WHERE cid = 10"#).await, "旧版");

    // 修订稿发布：只带状态，应更新原 cid，保留原字段和未提交的分类/标签，并只删除本修订稿。
    insert_content(&db, 20, "修订标题", "rev-slug", 1_700_000_200, "修订正文", "post_draft", "draft", 10).await;
    insert_content(&db, 21, "更晚的修订", "rev-newer", 1_700_000_300, "更晚正文", "post_draft", "draft", 10).await;
    let (status, body, _) = call(
        &app,
        Request::builder()
            .method("POST")
            .uri("/action/xmlrpc")
            .header("content-type", "text/xml")
            .body(Body::from(rpc(
                20,
                "<member><name>post_status</name><value><string>publish</string></value></member>",
            )))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("<fault>"), "{body}");
    assert_eq!(scalar_text(&db, r#"SELECT title FROM "typecho_contents" WHERE cid = 10"#).await, "原文A");
    assert_eq!(scalar_text(&db, r#"SELECT slug FROM "typecho_contents" WHERE cid = 10"#).await, "post-a");
    assert_eq!(scalar_text(&db, r#"SELECT text FROM "typecho_contents" WHERE cid = 10"#).await, "旧版");
    assert_eq!(scalar_text(&db, r#"SELECT type FROM "typecho_contents" WHERE cid = 10"#).await, "post");
    assert_eq!(scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_contents" WHERE cid = 20"#).await, 0);
    assert_eq!(scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_contents" WHERE cid = 21"#).await, 1, "不能误删另一条更晚修订稿");
    assert_eq!(scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_relationships" WHERE cid = 10"#).await, 2, "未提交分类/标签应保留");

    // mt.publishPost 也必须晋升修订稿到原文，而不是把 *_draft 改成新的已发布正文。
    let publish_xml = r#"<?xml version="1.0"?><methodCall><methodName>mt.publishPost</methodName><params>
        <param><value><int>21</int></value></param>
        <param><value><string>admin</string></value></param>
        <param><value><string>adminpass</string></value></param>
        </params></methodCall>"#;
    let (status, body, _) = call(
        &app,
        Request::builder()
            .method("POST")
            .uri("/action/xmlrpc")
            .header("content-type", "text/xml")
            .body(Body::from(publish_xml))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("<fault>"), "{body}");
    assert_eq!(scalar_text(&db, r#"SELECT title FROM "typecho_contents" WHERE cid = 10"#).await, "更晚的修订");
    assert_eq!(scalar_text(&db, r#"SELECT slug FROM "typecho_contents" WHERE cid = 10"#).await, "rev-newer");
    assert_eq!(scalar_text(&db, r#"SELECT text FROM "typecho_contents" WHERE cid = 10"#).await, "更晚正文");
    assert_eq!(scalar_text(&db, r#"SELECT type FROM "typecho_contents" WHERE cid = 10"#).await, "post");
    assert_eq!(scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_contents" WHERE cid = 21"#).await, 0);
    assert_eq!(scalar_i64(&db, r#"SELECT COUNT(*) FROM "typecho_contents" WHERE type IN ('post','post_draft')"#).await, 1, "不能产生第二篇正文");
}

#[tokio::test]
async fn contributor_can_resave_post_with_editor_uploaded_attachment() {
    let (_app, db) = boot().await;
    let stored = tiebidli::auth::md5_hex(b"contribpass");
    sqlx::query(
        r#"INSERT INTO "typecho_users"
        ("uid","name","password","mail","url","screenName","created","activated","logged","group","authCode")
        VALUES (2, 'contributor', ?, 'c@example.com', '', '投稿者', 1600000000, 1, 0, 'contributor', NULL)"#,
    )
    .bind(stored)
    .execute(&db.pool)
    .await
    .unwrap();
    // 编辑（uid=1）替作者（uid=2）的文章 cid=10 上传并挂载附件 78。
    insert_content(&db, 78, "编辑上传的图", "editor-att", 1_700_000_100, "x", "attachment", "publish", 10).await;
    let save = tiebidli::write::EditorSave {
        input: tiebidli::write::ContentInput {
            cid: Some(10),
            title: "作者修订".into(),
            slug: "post-a".into(),
            text: "作者正文".into(),
            created: 1_700_000_000,
            kind: "post".into(),
            status: "publish".into(),
            password: String::new(),
            allow_comment: true,
            allow_ping: true,
            allow_feed: true,
            author_id: 2,
            parent: 0,
            sort_order: 0,
            categories: vec![1],
            tags: vec!["标签甲".into()],
        },
        fields: None,
        attachments: Some(vec![78]),
        attachment_parent: 10,
        delete_revision_of: None,
        actor_uid: 2,
        actor_is_editor: false,
    };
    let cid = db.save_editor(&save).await.expect("作者应能保留编辑上传的既有附件并保存文章");
    assert_eq!(cid, 10);
    assert_eq!(scalar_text(&db, r#"SELECT title FROM "typecho_contents" WHERE cid = 10"#).await, "作者修订");
    assert_eq!(scalar_i64(&db, r#"SELECT parent FROM "typecho_contents" WHERE cid = 78"#).await, 10);
    assert_eq!(scalar_i64(&db, r#"SELECT authorId FROM "typecho_contents" WHERE cid = 78"#).await, 1, "保留附件上传者不变");
}

#[tokio::test]
async fn backup_page_states_dat_scope() {
    let (app, db) = boot().await;
    let cookie = login(&app).await;
    let (status, body, _) = authed(&app, &db, "GET", "/admin/backup.php", &cookie, "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("contents.views"), "{body}");
    assert!(body.contains("上传文件"), "{body}");
    assert!(body.contains("插件表"), "{body}");
}

#[tokio::test]
async fn mysql_field_round_trip_when_configured() {
    let Some(url) = std::env::var("TIEBIDLI_MYSQL_URL").ok().filter(|s| !s.trim().is_empty()) else {
        eprintln!("skip: TIEBIDLI_MYSQL_URL 未设置，需求 2.5 未验证");
        return;
    };
    let db = Db::connect(&url, "cut_").await.expect("mysql connect");
    for table in [
        "comments",
        "contents",
        "fields",
        "metas",
        "options",
        "relationships",
        "users",
    ] {
        let sql = format!("DROP TABLE IF EXISTS `cut_{table}`");
        sqlx::query(&sql).execute(&db.pool).await.expect("drop");
    }
    let schema = include_str!("../schema/typecho-1.2-mysql.sql")
        .replace("typecho_", "cut_")
        .replace("%engine%", "InnoDB")
        .replace("%charset%", "utf8mb4");
    for stmt in schema.split(';') {
        let stmt = stmt
            .lines()
            .filter(|line| !line.trim().starts_with("--"))
            .collect::<Vec<_>>()
            .join("\n");
        let stmt = stmt.trim();
        if stmt.is_empty() {
            continue;
        }
        sqlx::query(stmt).execute(&db.pool).await.expect("schema");
    }
    sqlx::query(
        "INSERT INTO `cut_users` (`uid`,`name`,`password`,`mail`,`url`,`screenName`,`created`,`activated`,`logged`,`group`,`authCode`)
         VALUES (1, 'admin', ?, 'admin@example.com', 'https://example.com', '站长', 1600000000, 1, 0, 'administrator', NULL)",
    )
    .bind(tiebidli::auth::md5_hex(b"adminpass"))
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO `cut_contents` (`cid`,`title`,`slug`,`created`,`modified`,`text`,`order`,`authorId`,`template`,`type`,`status`,`password`,`commentsNum`,`allowComment`,`allowPing`,`allowFeed`,`parent`)
         VALUES (10, '原文A', 'post-a', 1700000000, 1700000000, '旧版', 0, 1, NULL, 'post', 'publish', '', 0, '1', '1', '1', 0)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO `cut_fields` (`cid`,`name`,`type`,`str_value`,`int_value`,`float_value`)
         VALUES (10, 'payload', 'json', '{\"label\":\"old\"}', 0, 0)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    for (name, value) in [
        ("title", "测试博客"),
        ("description", "描述"),
        ("siteUrl", "http://test.local"),
        ("pageSize", "5"),
        ("timezone", "0"),
        ("frontPage", "recent"),
        ("rewrite", "1"),
        ("secret", "test-secret"),
    ] {
        sqlx::query("INSERT INTO `cut_options` (`name`,`user`,`value`) VALUES (?, 0, ?)")
            .bind(name)
            .bind(value)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let uploads = std::env::temp_dir().join(format!("tiebidli-cutover-mysql-{}", std::process::id()));
    std::fs::create_dir_all(&uploads).unwrap();
    let mut cfg = Config::for_test(&url);
    cfg.prefix = "cut_".into();
    cfg.uploads_dir = Some(uploads);
    let app = build_router(Arc::new(AppState::new(db.clone(), cfg)));
    let cookie = login(&app).await;
    let form = format!(
        "title={}&slug=post-a&text={}&do=publish&visibility=publish&date=1700000000&fieldNames[]=payload&fieldTypes[]=json&fieldValues[]={}&fieldLoaded[]=payload",
        enc("只改标题"),
        enc("旧版"),
        enc(r#"{"label":"old"}"#)
    );
    for _ in 0..2 {
        let (status, body, _) = authed(&app, &db, "POST", "/action/contents-post-edit?cid=10", &cookie, &form).await;
        assert_eq!(status, StatusCode::FOUND, "{body}");
    }
    let stored: String = sqlx::query_scalar("SELECT str_value FROM `cut_fields` WHERE cid = 10 AND name = 'payload'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(stored, r#"{"label":"old"}"#);
}
