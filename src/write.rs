//! 后台和 XML-RPC 共用的写入。列名对齐 Typecho 1.2，不改表结构。

use crate::db::{col_i64, col_str, is_yes, Db};
use crate::model::{Comment, Meta, Post};
use crate::phpval::PhpValue;
use crate::repo::NewComment;
use std::collections::HashMap;

pub struct ContentInput {
    pub cid: Option<i64>,
    pub title: String,
    pub slug: String,
    pub text: String,
    pub created: i64,
    pub kind: String,
    pub status: String,
    pub password: String,
    pub allow_comment: bool,
    pub allow_ping: bool,
    pub allow_feed: bool,
    pub author_id: i64,
    pub parent: i64,
    pub sort_order: i64,
    pub categories: Vec<i64>,
    pub tags: Vec<String>,
}

pub struct MetaInput {
    pub mid: Option<i64>,
    pub name: String,
    pub slug: String,
    pub kind: String,
    pub description: String,
    pub parent: i64,
}

pub struct FieldInput {
    pub name: String,
    pub kind: String,
    pub value: String,
}

pub struct FieldRow {
    pub name: String,
    pub kind: String,
    pub str_value: String,
    pub int_value: i64,
    pub float_text: String,
}

pub struct UserInput {
    pub uid: Option<i64>,
    pub name: String,
    pub password: String,
    pub mail: String,
    pub url: String,
    pub screen: String,
    pub group: String,
    pub created: i64,
}

impl Db {
    pub async fn save_content(&self, input: &ContentInput) -> Result<i64, sqlx::Error> {
        let mut tx = self.begin().await?;
        let cid = save_content_tx(self, &mut tx, input).await?;
        tx.commit().await?;
        Ok(cid)
    }

    pub async fn set_content_status(&self, cid: i64, status: &str) -> Result<(), sqlx::Error> {
        let status = match status {
            "publish" | "hidden" | "private" | "waiting" | "draft" => status,
            _ => return Ok(()),
        };
        let sql = format!("UPDATE {} SET status = ? WHERE cid = ?", self.table("contents"));
        sqlx::query(&sql)
            .bind(status)
            .bind(cid)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_content(&self, cid: i64) -> Result<(), sqlx::Error> {
        if let Some(revision) = self.revision_of_parent(cid).await? {
            self.delete_content_row(revision).await?;
        }
        self.unattach_files(cid).await?;
        self.delete_content_row(cid).await
    }

    async fn delete_content_row(&self, cid: i64) -> Result<(), sqlx::Error> {
        let mids = related_mids(self, cid).await?;
        for table in ["relationships", "comments", "fields", "contents"] {
            let sql = format!("DELETE FROM {} WHERE cid = ?", self.table(table));
            sqlx::query(&sql).bind(cid).execute(&self.pool).await?;
        }
        for mid in mids {
            recount_meta(self, mid).await?;
        }
        Ok(())
    }

    async fn unattach_files(&self, parent: i64) -> Result<(), sqlx::Error> {
        let sql = format!(
            "UPDATE {} SET parent = 0 WHERE parent = ? AND type = 'attachment'",
            self.table("contents")
        );
        sqlx::query(&sql).bind(parent).execute(&self.pool).await?;
        Ok(())
    }

    /// 同一原文若有多条修订稿，取 `cid` 最大的一条。
    pub async fn revision_of_parent(&self, parent: i64) -> Result<Option<i64>, sqlx::Error> {
        let sql = format!(
            "SELECT cid FROM {} WHERE parent = ? AND (type = 'post_draft' OR type = 'page_draft') \
             ORDER BY cid DESC LIMIT 1",
            self.table("contents")
        );
        let row = sqlx::query(&sql).bind(parent).fetch_optional(&self.pool).await?;
        Ok(row.and_then(|r| col_i64(&r, "cid").ok()))
    }

    pub async fn delete_revision_of(&self, parent: i64) -> Result<(), sqlx::Error> {
        if let Some(revision) = self.revision_of_parent(parent).await? {
            self.delete_content_row(revision).await?;
        }
        Ok(())
    }

    pub async fn list_contents(&self, kind: &str, limit: i64) -> Result<Vec<Post>, sqlx::Error> {
        let sql = format!(
            "SELECT {cols} FROM {contents} c LEFT JOIN {users} u ON c.authorId = u.uid \
             WHERE c.type = ? ORDER BY c.created DESC, c.cid DESC LIMIT ?",
            cols = content_cols(self),
            contents = self.table("contents"),
            users = self.table("users"),
        );
        let rows = sqlx::query(&sql)
            .bind(kind)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        let mut posts = Vec::new();
        for row in &rows {
            posts.push(map_post_row(row)?);
        }
        attach_terms(self, &mut posts).await?;
        Ok(posts)
    }

    /// 后台文章/页面列表。Typecho 把草稿写成 `post_draft` / `page_draft`，`status` 仍常是 `publish`。
    pub async fn list_manage_contents(&self, kind: &str, limit: i64) -> Result<Vec<Post>, sqlx::Error> {
        let draft = format!("{kind}_draft");
        let sql = format!(
            "SELECT {cols} FROM {contents} c LEFT JOIN {users} u ON c.authorId = u.uid \
             WHERE c.type = ? OR c.type = ? ORDER BY c.created DESC, c.cid DESC LIMIT ?",
            cols = content_cols(self),
            contents = self.table("contents"),
            users = self.table("users"),
        );
        let rows = sqlx::query(&sql)
            .bind(kind)
            .bind(&draft)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        let mut posts = Vec::new();
        for row in &rows {
            posts.push(map_post_row(row)?);
        }
        attach_terms(self, &mut posts).await?;
        Ok(posts)
    }

    pub async fn save_meta(&self, input: &MetaInput) -> Result<i64, sqlx::Error> {
        let name = trunc(&input.name, 150);
        let slug = {
            let raw = if input.slug.trim().is_empty() {
                slugify(&name)
            } else {
                slugify(&input.slug)
            };
            if raw.is_empty() {
                format!("m-{}", chrono::Utc::now().timestamp())
            } else {
                trunc(&raw, 150)
            }
        };
        let order = self.order_col();
        if let Some(mid) = input.mid {
            let sql = format!(
                "UPDATE {} SET name = ?, slug = ?, type = ?, description = ?, parent = ? WHERE mid = ?",
                self.table("metas")
            );
            sqlx::query(&sql)
                .bind(&name)
                .bind(&slug)
                .bind(&input.kind)
                .bind(trunc(&input.description, 150))
                .bind(input.parent)
                .bind(mid)
                .execute(&self.pool)
                .await?;
            let _ = order;
            Ok(mid)
        } else {
            let sql = format!(
                "INSERT INTO {} (name, slug, type, description, count, {order}, parent) VALUES (?, ?, ?, ?, 0, 0, ?)",
                self.table("metas")
            );
            let res = sqlx::query(&sql)
                .bind(&name)
                .bind(&slug)
                .bind(&input.kind)
                .bind(trunc(&input.description, 150))
                .bind(input.parent)
                .execute(&self.pool)
                .await?;
            last_id(self, res.last_insert_id().unwrap_or(0), "metas", "mid").await
        }
    }

    pub async fn delete_meta(&self, mid: i64) -> Result<(), sqlx::Error> {
        let sql = format!("DELETE FROM {} WHERE mid = ?", self.table("relationships"));
        sqlx::query(&sql).bind(mid).execute(&self.pool).await?;
        let sql = format!("DELETE FROM {} WHERE mid = ?", self.table("metas"));
        sqlx::query(&sql).bind(mid).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn list_metas(&self, kind: &str) -> Result<Vec<Meta>, sqlx::Error> {
        let order = self.order_col();
        let sql = format!(
            "SELECT mid, name, slug, type, description, count, {order} AS sort_order, parent \
             FROM {} WHERE type = ? ORDER BY {order} ASC, mid ASC",
            self.table("metas")
        );
        let rows = sqlx::query(&sql).bind(kind).fetch_all(&self.pool).await?;
        rows.iter().map(map_meta_row).collect()
    }

    pub async fn set_comment_status(&self, coid: i64, status: &str) -> Result<(), sqlx::Error> {
        let status = match status {
            "approved" | "waiting" | "spam" => status,
            _ => "waiting",
        };
        let sql = format!(
            "UPDATE {} SET status = ? WHERE coid = ?",
            self.table("comments")
        );
        sqlx::query(&sql)
            .bind(status)
            .bind(coid)
            .execute(&self.pool)
            .await?;
        if let Some(cid) = comment_cid(self, coid).await? {
            refresh_comment_count(self, cid).await?;
        }
        Ok(())
    }

    pub async fn comment_author(&self, coid: i64) -> Result<i64, sqlx::Error> {
        let sql = format!("SELECT authorId FROM {} WHERE coid = ?", self.table("comments"));
        let row = sqlx::query(&sql)
            .bind(coid)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        crate::db::col_i64(&row, "authorId")
    }

    pub async fn update_comment_text(&self, coid: i64, text: &str) -> Result<(), sqlx::Error> {
        let sql = format!("UPDATE {} SET text = ? WHERE coid = ?", self.table("comments"));
        sqlx::query(&sql).bind(text).bind(coid).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn delete_comment(&self, coid: i64) -> Result<(), sqlx::Error> {
        let cid = comment_cid(self, coid).await?;
        // 连同所有子孙回复一起删除，避免留下指向不存在父级的孤儿评论。
        let mut pending = vec![coid];
        let mut i = 0;
        while i < pending.len() {
            let sql = format!("SELECT coid FROM {} WHERE parent = ?", self.table("comments"));
            let rows = sqlx::query(&sql)
                .bind(pending[i])
                .fetch_all(&self.pool)
                .await?;
            for row in &rows {
                if let Ok(child) = crate::db::col_i64(row, "coid") {
                    if child > 0 && !pending.contains(&child) {
                        pending.push(child);
                    }
                }
            }
            i += 1;
        }
        let sql = format!("DELETE FROM {} WHERE coid = ?", self.table("comments"));
        for id in pending {
            sqlx::query(&sql).bind(id).execute(&self.pool).await?;
        }
        if let Some(cid) = cid {
            refresh_comment_count(self, cid).await?;
        }
        Ok(())
    }

    pub async fn list_comments(&self, limit: i64) -> Result<Vec<Comment>, sqlx::Error> {
        let sql = format!(
            "SELECT coid, cid, created, author, authorId, ownerId, mail, url, ip, agent, text, type, status, parent \
             FROM {} ORDER BY created DESC, coid DESC LIMIT ?",
            self.table("comments")
        );
        let rows = sqlx::query(&sql).bind(limit).fetch_all(&self.pool).await?;
        Ok(rows.iter().map(map_comment_row).collect())
    }

    pub async fn ping_exists(&self, cid: i64, url: &str) -> Result<bool, sqlx::Error> {
        let n = scalar(
            self,
            &format!(
                "SELECT COUNT(*) AS n FROM {} WHERE cid = ? AND url = ? AND type <> 'comment'",
                self.table("comments")
            ),
            cid,
            Some(url),
        )
        .await?;
        Ok(n > 0)
    }

    pub async fn spam_from_ip(&self, ip: &str) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE status = 'spam' AND ip = ?",
            self.table("comments")
        );
        let row = sqlx::query(&sql).bind(ip).fetch_optional(&self.pool).await?;
        Ok(row
            .as_ref()
            .map(|r| col_i64(r, "n").unwrap_or(0))
            .unwrap_or(0)
            > 0)
    }

    pub async fn insert_feedback(&self, c: &NewComment) -> Result<i64, sqlx::Error> {
        self.insert_comment(c).await
    }

    pub async fn user_options(&self, uid: i64) -> Result<HashMap<String, String>, sqlx::Error> {
        let user_col = self.quote("user");
        let sql = format!(
            "SELECT name, value, {user_col} AS owner FROM {} WHERE {user_col} = 0 OR {user_col} = ?",
            self.table("options")
        );
        let rows = sqlx::query(&sql).bind(uid).fetch_all(&self.pool).await?;
        let mut base = HashMap::new();
        let mut own = HashMap::new();
        for row in &rows {
            let slot = if col_i64(row, "owner").unwrap_or(0) == uid {
                &mut own
            } else {
                &mut base
            };
            slot.insert(col_str(row, "name"), col_str(row, "value"));
        }
        base.extend(own);
        Ok(base)
    }

    pub async fn set_user_option(&self, uid: i64, name: &str, value: &str) -> Result<(), sqlx::Error> {
        let name = trunc(name, 32);
        let user_col = self.quote("user");
        let count_sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE name = ? AND {user_col} = ?",
            self.table("options")
        );
        let row = sqlx::query(&count_sql)
            .bind(&name)
            .bind(uid)
            .fetch_optional(&self.pool)
            .await?;
        let exists = row
            .as_ref()
            .map(|r| col_i64(r, "n").unwrap_or(0))
            .unwrap_or(0)
            > 0;
        if exists {
            let sql = format!(
                "UPDATE {} SET value = ? WHERE name = ? AND {user_col} = ?",
                self.table("options")
            );
            sqlx::query(&sql)
                .bind(value)
                .bind(&name)
                .bind(uid)
                .execute(&self.pool)
                .await?;
        } else {
            let sql = format!(
                "INSERT INTO {} (name, {user_col}, value) VALUES (?, ?, ?)",
                self.table("options")
            );
            sqlx::query(&sql)
                .bind(&name)
                .bind(uid)
                .bind(value)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    pub async fn screen_taken(&self, uid: i64, screen: &str) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE screenName = ? AND uid <> ?",
            self.table("users")
        );
        let row = sqlx::query(&sql)
            .bind(screen)
            .bind(uid)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row
            .as_ref()
            .map(|r| col_i64(r, "n").unwrap_or(0))
            .unwrap_or(0)
            > 0)
    }

    pub async fn login_name_taken(&self, uid: i64, name: &str) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE name = ? AND uid <> ?",
            self.table("users")
        );
        let row = sqlx::query(&sql)
            .bind(name)
            .bind(uid)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row
            .as_ref()
            .map(|r| col_i64(r, "n").unwrap_or(0))
            .unwrap_or(0)
            > 0)
    }

    pub async fn mail_taken(&self, uid: i64, mail: &str) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE mail = ? AND uid <> ?",
            self.table("users")
        );
        let row = sqlx::query(&sql)
            .bind(mail)
            .bind(uid)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row
            .as_ref()
            .map(|r| col_i64(r, "n").unwrap_or(0))
            .unwrap_or(0)
            > 0)
    }

    pub async fn update_own_profile(
        &self,
        uid: i64,
        screen: &str,
        mail: &str,
        url: &str,
    ) -> Result<(), sqlx::Error> {
        let sql = format!(
            "UPDATE {} SET screenName = ?, mail = ?, url = ? WHERE uid = ?",
            self.table("users")
        );
        sqlx::query(&sql)
            .bind(trunc(screen, 32))
            .bind(trunc(mail, 150))
            .bind(trunc(url, 150))
            .bind(uid)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn update_password(&self, uid: i64, password: &str) -> Result<(), sqlx::Error> {
        let sql = format!(
            "UPDATE {} SET password = ? WHERE uid = ?",
            self.table("users")
        );
        sqlx::query(&sql)
            .bind(password)
            .bind(uid)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn profile_stats(&self, uid: i64) -> Result<(i64, i64, i64, i64), sqlx::Error> {
        let posts = count_where(
            self,
            &format!(
                "SELECT COUNT(*) AS n FROM {} WHERE type = 'post' AND status = 'publish' AND authorId = ?",
                self.table("contents")
            ),
            uid,
        )
        .await?;
        let comments = count_where(
            self,
            &format!(
                "SELECT COUNT(*) AS n FROM {} WHERE status = 'approved' AND ownerId = ?",
                self.table("comments")
            ),
            uid,
        )
        .await?;
        let categories_sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE type = 'category'",
            self.table("metas")
        );
        let categories_row = sqlx::query(&categories_sql)
            .fetch_optional(&self.pool)
            .await?;
        let categories = categories_row
            .as_ref()
            .map(|r| col_i64(r, "n").unwrap_or(0))
            .unwrap_or(0);
        let logged_sql = format!(
            "SELECT logged AS n FROM {} WHERE uid = ? LIMIT 1",
            self.table("users")
        );
        let row = sqlx::query(&logged_sql)
            .bind(uid)
            .fetch_optional(&self.pool)
            .await?;
        let logged = row
            .as_ref()
            .map(|r| col_i64(r, "n").unwrap_or(0))
            .unwrap_or(0);
        Ok((posts, comments, categories, logged))
    }

    pub async fn comment_by_coid(&self, coid: i64) -> Result<Option<Comment>, sqlx::Error> {
        let sql = format!(
            "SELECT coid, cid, created, author, authorId, ownerId, mail, url, ip, agent, text, type, status, parent \
             FROM {} WHERE coid = ? LIMIT 1",
            self.table("comments")
        );
        let row = sqlx::query(&sql)
            .bind(coid)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.as_ref().map(map_comment_row))
    }

    pub async fn update_comment(
        &self,
        coid: i64,
        author: &str,
        mail: &str,
        url: &str,
        text: &str,
    ) -> Result<(), sqlx::Error> {
        let sql = format!(
            "UPDATE {} SET author = ?, mail = ?, url = ?, text = ? WHERE coid = ?",
            self.table("comments")
        );
        sqlx::query(&sql)
            .bind(trunc(author, 150))
            .bind(empty_null(&trunc(mail, 150)))
            .bind(empty_null(&trunc(url, 255)))
            .bind(text)
            .bind(coid)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn fields_for(&self, cid: i64) -> Result<Vec<FieldRow>, sqlx::Error> {
        // MySQL 的 CAST 目标类型没有 TEXT（SQLite 才有），必须按方言选择。
        let cast = float_cast(&self.dialect);
        let sql = format!(
            "SELECT name, type, str_value, int_value, {cast} AS float_text \
             FROM {} WHERE cid = ? ORDER BY name ASC",
            self.table("fields")
        );
        let rows = sqlx::query(&sql).bind(cid).fetch_all(&self.pool).await?;
        Ok(rows
            .iter()
            .map(|row| FieldRow {
                name: col_str(row, "name"),
                kind: col_str(row, "type"),
                str_value: col_str(row, "str_value"),
                int_value: col_i64(row, "int_value").unwrap_or(0),
                float_text: col_str(row, "float_text"),
            })
            .collect())
    }

    pub async fn replace_fields(&self, cid: i64, fields: &[FieldInput]) -> Result<(), sqlx::Error> {
        let mut tx = self.begin().await?;
        apply_fields_tx(self, &mut tx, cid, fields, &[], false)
            .await
            .map_err(|err| match err {
                SaveError::Db(err) => err,
                SaveError::Invalid(_) => sqlx::Error::Protocol("字段无法保存".into()),
            })?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_option(&self, name: &str, value: &str) -> Result<(), sqlx::Error> {
        let name = trunc(name, 32);
        let sql = format!(
            "UPDATE {} SET value = ? WHERE name = ? AND user = 0",
            self.table("options")
        );
        let res = sqlx::query(&sql)
            .bind(value)
            .bind(&name)
            .execute(&self.pool)
            .await?;
        if res.rows_affected() == 0 {
            let sql = format!(
                "INSERT INTO {} (name, user, value) VALUES (?, 0, ?)",
                self.table("options")
            );
            sqlx::query(&sql)
                .bind(&name)
                .bind(value)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    pub async fn delete_option(&self, name: &str) -> Result<(), sqlx::Error> {
        let sql = format!(
            "DELETE FROM {} WHERE name = ? AND user = 0",
            self.table("options")
        );
        sqlx::query(&sql).bind(name).execute(&self.pool).await?;
        Ok(())
    }

    /// 删掉这个名字的全部行，包括 `user != 0` 的个人插件设置。
    pub async fn delete_option_all(&self, name: &str) -> Result<(), sqlx::Error> {
        let sql = format!("DELETE FROM {} WHERE name = ?", self.table("options"));
        sqlx::query(&sql).bind(name).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn save_user(&self, input: &UserInput) -> Result<i64, sqlx::Error> {
        let group_col = self.quote("group");
        let name = trunc(&input.name, 32);
        let screen = trunc(&input.screen, 32);
        let mail = trunc(&input.mail, 150);
        let url = trunc(&input.url, 150);
        let group = match input.group.as_str() {
            "administrator" | "editor" | "contributor" | "subscriber" => input.group.as_str(),
            _ => "subscriber",
        };
        if let Some(uid) = input.uid {
            if input.password.is_empty() {
                let sql = format!(
                    "UPDATE {} SET name = ?, mail = ?, url = ?, screenName = ?, {group_col} = ? WHERE uid = ?",
                    self.table("users")
                );
                sqlx::query(&sql)
                    .bind(&name)
                    .bind(&mail)
                    .bind(&url)
                    .bind(&screen)
                    .bind(group)
                    .bind(uid)
                    .execute(&self.pool)
                    .await?;
            } else {
                let sql = format!(
                    "UPDATE {} SET name = ?, password = ?, mail = ?, url = ?, screenName = ?, {group_col} = ? WHERE uid = ?",
                    self.table("users")
                );
                sqlx::query(&sql)
                    .bind(&name)
                    .bind(crate::auth::hash_password(&input.password))
                    .bind(&mail)
                    .bind(&url)
                    .bind(&screen)
                    .bind(group)
                    .bind(uid)
                    .execute(&self.pool)
                    .await?;
            }
            Ok(uid)
        } else {
            let sql = format!(
                "INSERT INTO {} (name, password, mail, url, screenName, created, activated, logged, {group_col}, authCode) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, NULL)",
                self.table("users")
            );
            let res = sqlx::query(&sql)
                .bind(&name)
                .bind(crate::auth::hash_password(&input.password))
                .bind(&mail)
                .bind(&url)
                .bind(&screen)
                .bind(input.created)
                .bind(input.created)
                .bind(group)
                .execute(&self.pool)
                .await?;
            last_id(self, res.last_insert_id().unwrap_or(0), "users", "uid").await
        }
    }

    pub async fn delete_user(&self, uid: i64) -> Result<(), sqlx::Error> {
        let sql = format!("DELETE FROM {} WHERE uid = ?", self.table("users"));
        sqlx::query(&sql).bind(uid).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn list_users(&self) -> Result<Vec<crate::auth::SessionUser>, sqlx::Error> {
        let group = self.quote("group");
        let sql = format!(
            "SELECT uid, name, mail, url, screenName, {group} AS user_group, logged FROM {} ORDER BY uid ASC",
            self.table("users")
        );
        let rows = sqlx::query(&sql).fetch_all(&self.pool).await?;
        Ok(rows
            .iter()
            .map(|row| crate::auth::SessionUser {
                uid: col_i64(row, "uid").unwrap_or(0),
                name: col_str(row, "name"),
                screen: col_str(row, "screenName"),
                mail: col_str(row, "mail"),
                url: col_str(row, "url"),
                group: col_str(row, "user_group"),
                logged: col_i64(row, "logged").unwrap_or(0),
                auth_code: String::new(),
            })
            .collect())
    }

    pub async fn post_counts(&self) -> Result<HashMap<i64, i64>, sqlx::Error> {
        let sql = format!(
            "SELECT authorId, COUNT(*) AS n FROM {} WHERE type = 'post' GROUP BY authorId",
            self.table("contents")
        );
        let rows = sqlx::query(&sql).fetch_all(&self.pool).await?;
        let mut counts = HashMap::new();
        for row in rows {
            let Some(uid) = col_i64(&row, "authorId").ok() else {
                continue;
            };
            counts.insert(uid, col_i64(&row, "n").unwrap_or(0));
        }
        Ok(counts)
    }

    pub async fn meta_by_name(&self, kind: &str, name: &str) -> Result<Option<i64>, sqlx::Error> {
        let sql = format!(
            "SELECT mid FROM {} WHERE type = ? AND name = ? LIMIT 1",
            self.table("metas")
        );
        let row = sqlx::query(&sql)
            .bind(kind)
            .bind(name)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| col_i64(&r, "mid").ok()))
    }

    pub async fn count_admins(&self) -> Result<i64, sqlx::Error> {
        let group = self.quote("group");
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE {group} = 'administrator'",
            self.table("users")
        );
        let row = sqlx::query(&sql).fetch_optional(&self.pool).await?;
        Ok(row
            .as_ref()
            .map(|r| col_i64(r, "n").unwrap_or(0))
            .unwrap_or(0))
    }

    pub async fn meta_by_id(&self, mid: i64) -> Result<Option<Meta>, sqlx::Error> {
        let order = self.order_col();
        let sql = format!(
            "SELECT mid, name, slug, type, description, count, {order} AS sort_order, parent \
             FROM {} WHERE mid = ? LIMIT 1",
            self.table("metas")
        );
        let row = sqlx::query(&sql).bind(mid).fetch_optional(&self.pool).await?;
        row.as_ref().map(map_meta_row).transpose()
    }

    pub async fn category_name_taken(&self, name: &str, except: i64) -> Result<bool, sqlx::Error> {
        self.meta_value_taken("category", "name", name, except).await
    }

    pub async fn category_slug_taken(&self, slug: &str, except: i64) -> Result<bool, sqlx::Error> {
        self.meta_value_taken("category", "slug", slug, except).await
    }

    pub async fn attachment_slug_taken(&self, slug: &str, except: i64) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "SELECT cid FROM {} WHERE type = 'attachment' AND slug = ? AND cid <> ? LIMIT 1",
            self.table("contents")
        );
        let row = sqlx::query(&sql)
            .bind(slug)
            .bind(except)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    async fn meta_value_taken(
        &self,
        kind: &str,
        column: &str,
        value: &str,
        except: i64,
    ) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "SELECT mid FROM {} WHERE type = ? AND {column} = ? AND mid <> ? LIMIT 1",
            self.table("metas")
        );
        let row = sqlx::query(&sql)
            .bind(kind)
            .bind(value)
            .bind(except)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    pub async fn max_category_order(&self, parent: i64) -> Result<i64, sqlx::Error> {
        let order = self.order_col();
        let sql = format!(
            "SELECT MAX({order}) AS n FROM {} WHERE type = 'category' AND parent = ?",
            self.table("metas")
        );
        let row = sqlx::query(&sql)
            .bind(parent)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row
            .as_ref()
            .and_then(|r| col_i64(r, "n").ok())
            .unwrap_or(0))
    }

    /// 新增或更新分类。父级变化时把 `order` 放到新父级的末尾。
    pub async fn save_category(&self, input: &MetaInput) -> Result<i64, sqlx::Error> {
        let name = trunc(&input.name, 150);
        let slug_source = if input.slug.trim().is_empty() {
            name.as_str()
        } else {
            input.slug.trim()
        };
        let slug = trunc(&typecho_slug(slug_source), 150);
        let description = trunc(&input.description, 150);
        let parent = input.parent.max(0);
        let order = self.order_col();
        if let Some(mid) = input.mid {
            let current = self.meta_by_id(mid).await?;
            let parent_changed = current.as_ref().map(|m| m.parent) != Some(parent);
            if parent_changed {
                let next = self.max_category_order(parent).await? + 1;
                let sql = format!(
                    "UPDATE {} SET name = ?, slug = ?, type = 'category', description = ?, parent = ?, {order} = ? WHERE mid = ?",
                    self.table("metas")
                );
                sqlx::query(&sql)
                    .bind(&name)
                    .bind(&slug)
                    .bind(&description)
                    .bind(parent)
                    .bind(next)
                    .bind(mid)
                    .execute(&self.pool)
                    .await?;
            } else {
                let sql = format!(
                    "UPDATE {} SET name = ?, slug = ?, type = 'category', description = ?, parent = ? WHERE mid = ?",
                    self.table("metas")
                );
                sqlx::query(&sql)
                    .bind(&name)
                    .bind(&slug)
                    .bind(&description)
                    .bind(parent)
                    .bind(mid)
                    .execute(&self.pool)
                    .await?;
            }
            Ok(mid)
        } else {
            let next = self.max_category_order(parent).await? + 1;
            let sql = format!(
                "INSERT INTO {} (name, slug, type, description, count, {order}, parent) VALUES (?, ?, 'category', ?, 0, ?, ?)",
                self.table("metas")
            );
            let res = sqlx::query(&sql)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .bind(next)
                .bind(parent)
                .execute(&self.pool)
                .await?;
            last_id(self, res.last_insert_id().unwrap_or(0), "metas", "mid").await
        }
    }

    /// 删除分类：关系去掉，子分类挂到被删分类原来的父级。
    pub async fn delete_categories(&self, mids: &[i64]) -> Result<i64, sqlx::Error> {
        let mut deleted = 0i64;
        for mid in mids {
            let parent = self
                .meta_by_id(*mid)
                .await?
                .map(|m| m.parent)
                .unwrap_or(0);
            let sql = format!(
                "DELETE FROM {} WHERE mid = ? AND type = 'category'",
                self.table("metas")
            );
            let res = sqlx::query(&sql).bind(mid).execute(&self.pool).await?;
            if res.rows_affected() == 0 {
                continue;
            }
            let sql = format!("DELETE FROM {} WHERE mid = ?", self.table("relationships"));
            sqlx::query(&sql).bind(mid).execute(&self.pool).await?;
            let sql = format!(
                "UPDATE {} SET parent = ? WHERE parent = ?",
                self.table("metas")
            );
            sqlx::query(&sql)
                .bind(parent)
                .bind(mid)
                .execute(&self.pool)
                .await?;
            deleted += 1;
        }
        Ok(deleted)
    }

    /// 把若干分类并入目标：文章关系迁过去，子分类改父级，源分类删除，目标 `count` 按关系行数重写。
    pub async fn merge_categories(&self, target: i64, sources: &[i64]) -> Result<(), sqlx::Error> {
        let mut contents = self.relationship_cids(target).await?;
        for source in sources {
            if *source == target {
                continue;
            }
            let exists = self.relationship_cids(*source).await?;
            let sql = format!(
                "DELETE FROM {} WHERE mid = ? AND type = 'category'",
                self.table("metas")
            );
            sqlx::query(&sql).bind(source).execute(&self.pool).await?;
            let sql = format!("DELETE FROM {} WHERE mid = ?", self.table("relationships"));
            sqlx::query(&sql).bind(source).execute(&self.pool).await?;
            for cid in exists {
                if contents.contains(&cid) {
                    continue;
                }
                let sql = format!(
                    "INSERT INTO {} (cid, mid) VALUES (?, ?)",
                    self.table("relationships")
                );
                sqlx::query(&sql)
                    .bind(cid)
                    .bind(target)
                    .execute(&self.pool)
                    .await?;
                contents.push(cid);
            }
            let sql = format!(
                "UPDATE {} SET parent = ? WHERE parent = ?",
                self.table("metas")
            );
            sqlx::query(&sql)
                .bind(target)
                .bind(source)
                .execute(&self.pool)
                .await?;
        }
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE mid = ?",
            self.table("relationships")
        );
        let row = sqlx::query(&sql).bind(target).fetch_optional(&self.pool).await?;
        let n = row
            .as_ref()
            .and_then(|r| col_i64(r, "n").ok())
            .unwrap_or(0);
        let sql = format!("UPDATE {} SET count = ? WHERE mid = ?", self.table("metas"));
        sqlx::query(&sql)
            .bind(n)
            .bind(target)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn refresh_categories(&self, mids: &[i64]) -> Result<(), sqlx::Error> {
        for mid in mids {
            recount_meta(self, *mid).await?;
        }
        Ok(())
    }

    async fn relationship_cids(&self, mid: i64) -> Result<Vec<i64>, sqlx::Error> {
        let sql = format!(
            "SELECT cid FROM {} WHERE mid = ?",
            self.table("relationships")
        );
        let rows = sqlx::query(&sql).bind(mid).fetch_all(&self.pool).await?;
        Ok(rows.iter().filter_map(|r| col_i64(r, "cid").ok()).collect())
    }

    pub async fn update_attachment_fields(
        &self,
        cid: i64,
        title: &str,
        slug: &str,
        text: &str,
    ) -> Result<(), sqlx::Error> {
        let now = chrono::Utc::now().timestamp();
        let sql = format!(
            "UPDATE {} SET title = ?, slug = ?, text = ?, modified = ? WHERE cid = ? AND type = 'attachment'",
            self.table("contents")
        );
        sqlx::query(&sql)
            .bind(trunc(title, 150))
            .bind(trunc(slug, 150))
            .bind(text)
            .bind(now)
            .bind(cid)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 保存文章时把 `attachment[]` 挂到这篇文章上，顺序写进 `order`。
    pub async fn attach_files(&self, parent: i64, ids: &[i64]) -> Result<(), sqlx::Error> {
        let order = self.order_col();
        for (index, cid) in ids.iter().enumerate() {
            let sql = format!(
                "UPDATE {} SET parent = ?, status = 'publish', {order} = ? WHERE cid = ? AND type = 'attachment'",
                self.table("contents")
            );
            sqlx::query(&sql)
                .bind(parent)
                .bind((index as i64) + 1)
                .bind(cid)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// 更新正文并在同一事务内删除指定原文的附属修订稿（XML-RPC 发布修订稿用）。
    pub async fn save_content_drop_revision(
        &self,
        input: &ContentInput,
        drop_revision: Option<(i64, i64)>,
    ) -> Result<i64, sqlx::Error> {
        let mut tx = self.begin().await?;
        // 先删本条修订稿释放 slug 等唯一键，再更新原文；全部在同一事务，任一步失败都会回滚。
        if let Some((parent, revision)) = drop_revision {
            delete_revision_cid_tx(self, &mut tx, parent, revision).await?;
        }
        let cid = save_content_tx(self, &mut tx, input).await?;
        tx.commit().await?;
        Ok(cid)
    }

    /// 后台一次保存：内容、分类、标签、字段和附件在同一事务里提交。
    pub async fn save_editor(&self, save: &EditorSave) -> Result<i64, SaveError> {
        let mut tx = self.begin().await.map_err(SaveError::Db)?;
        let cid = save_content_tx(self, &mut tx, &save.input)
            .await
            .map_err(SaveError::Db)?;
        if let Some(fields) = &save.fields {
            apply_fields_tx(
                self,
                &mut tx,
                cid,
                &fields.fields,
                &fields.loaded,
                fields.loaded_submitted,
            )
            .await?;
        }
        if let Some(ids) = &save.attachments {
            let parent = if save.attachment_parent > 0 {
                save.attachment_parent
            } else {
                cid
            };
            attach_files_tx(
                self,
                &mut tx,
                parent,
                ids,
                save.actor_uid,
                save.actor_is_editor,
            )
            .await
            .map_err(SaveError::Db)?;
        }
        if let Some(parent) = save.delete_revision_of {
            delete_revision_tx(self, &mut tx, parent)
                .await
                .map_err(SaveError::Db)?;
        }
        tx.commit().await.map_err(SaveError::Db)?;
        Ok(cid)
    }

    pub async fn fields_for_checked(&self, cid: i64) -> Result<Vec<FieldRow>, sqlx::Error> {
        self.fields_for(cid).await
    }

    pub async fn list_manage_page(
        &self,
        filter: &ManageFilter,
    ) -> Result<(Vec<Post>, i64), sqlx::Error> {
        let (where_sql, binds) = manage_where(self, filter);
        let count_sql = format!(
            "SELECT COUNT(*) AS n FROM {} c WHERE {where_sql}",
            self.table("contents")
        );
        let total = fetch_count(self, &count_sql, &binds).await?;
        let offset = filter.page.saturating_sub(1) * filter.page_size;
        let sql = format!(
            "SELECT {cols} FROM {contents} c LEFT JOIN {users} u ON c.authorId = u.uid \
             WHERE {where_sql} ORDER BY c.created DESC, c.cid DESC LIMIT ? OFFSET ?",
            cols = content_cols(self),
            contents = self.table("contents"),
            users = self.table("users"),
        );
        let mut q = sqlx::query(&sql);
        for bind in &binds {
            q = bind_value(q, bind);
        }
        let rows = q
            .bind(filter.page_size)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        let mut posts = Vec::new();
        for row in &rows {
            posts.push(map_post_row(row)?);
        }
        attach_terms(self, &mut posts).await?;
        Ok((posts, total))
    }

    pub async fn count_manage(&self, filter: &ManageFilter) -> Result<i64, sqlx::Error> {
        let (where_sql, binds) = manage_where(self, filter);
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} c WHERE {where_sql}",
            self.table("contents")
        );
        fetch_count(self, &sql, &binds).await
    }

    pub async fn list_comments_page(
        &self,
        filter: &CommentFilter,
    ) -> Result<(Vec<Comment>, i64), sqlx::Error> {
        let (where_sql, binds) = comment_where(filter);
        let count_sql = format!(
            "SELECT COUNT(*) AS n FROM {comments} c LEFT JOIN {contents} p ON p.cid = c.cid WHERE {where_sql}",
            comments = self.table("comments"),
            contents = self.table("contents"),
        );
        let total = fetch_count(self, &count_sql, &binds).await?;
        let offset = filter.page.saturating_sub(1) * filter.page_size;
        let sql = format!(
            "SELECT c.coid, c.cid, c.created, c.author, c.authorId, c.ownerId, c.mail, c.url, c.ip, c.text, c.type, c.status, c.parent \
             FROM {comments} c LEFT JOIN {contents} p ON p.cid = c.cid \
             WHERE {where_sql} ORDER BY c.created DESC, c.coid DESC LIMIT ? OFFSET ?",
            comments = self.table("comments"),
            contents = self.table("contents"),
        );
        let mut q = sqlx::query(&sql);
        for bind in &binds {
            q = bind_value(q, bind);
        }
        let rows = q
            .bind(filter.page_size)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        Ok((rows.iter().map(map_comment_row).collect(), total))
    }

    pub async fn count_comments_status(&self, status: &str) -> Result<i64, sqlx::Error> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE status = ?",
            self.table("comments")
        );
        let row = sqlx::query(&sql).bind(status).fetch_optional(&self.pool).await?;
        Ok(row.as_ref().map(|r| col_i64(r, "n").unwrap_or(0)).unwrap_or(0))
    }

    pub async fn spam_comment_ids(&self) -> Result<Vec<i64>, sqlx::Error> {
        let sql = format!(
            "SELECT coid FROM {} WHERE status = 'spam' ORDER BY coid ASC",
            self.table("comments")
        );
        let rows = sqlx::query(&sql).fetch_all(&self.pool).await?;
        Ok(rows.iter().filter_map(|r| col_i64(r, "coid").ok()).collect())
    }

    pub async fn titles_for_cids(&self, cids: &[i64]) -> Result<HashMap<i64, (String, i64)>, sqlx::Error> {
        let mut out = HashMap::new();
        if cids.is_empty() {
            return Ok(out);
        }
        let marks = vec!["?"; cids.len()].join(",");
        let sql = format!(
            "SELECT cid, title, authorId FROM {} WHERE cid IN ({marks})",
            self.table("contents")
        );
        let mut q = sqlx::query(&sql);
        for cid in cids {
            q = q.bind(cid);
        }
        let rows = q.fetch_all(&self.pool).await?;
        for row in rows {
            let cid = col_i64(&row, "cid").unwrap_or(0);
            out.insert(cid, (col_str(&row, "title"), col_i64(&row, "authorId").unwrap_or(0)));
        }
        Ok(out)
    }

    pub async fn list_attachments_page(
        &self,
        author: Option<i64>,
        keywords: &str,
        page: i64,
        page_size: i64,
    ) -> Result<(Vec<Post>, i64), sqlx::Error> {
        let mut where_sql = String::from("c.type = 'attachment'");
        let mut binds = Vec::new();
        if let Some(uid) = author {
            where_sql.push_str(" AND c.authorId = ?");
            binds.push(SqlBind::I64(uid));
        }
        push_keywords(&mut where_sql, &mut binds, "c.title", keywords);
        let count_sql = format!(
            "SELECT COUNT(*) AS n FROM {} c WHERE {where_sql}",
            self.table("contents")
        );
        let total = fetch_count(self, &count_sql, &binds).await?;
        let offset = page.saturating_sub(1) * page_size;
        let sql = format!(
            "SELECT {cols} FROM {contents} c LEFT JOIN {users} u ON c.authorId = u.uid \
             WHERE {where_sql} ORDER BY c.created DESC, c.cid DESC LIMIT ? OFFSET ?",
            cols = content_cols(self),
            contents = self.table("contents"),
            users = self.table("users"),
        );
        let mut q = sqlx::query(&sql);
        for bind in &binds {
            q = bind_value(q, bind);
        }
        let rows = q.bind(page_size).bind(offset).fetch_all(&self.pool).await?;
        let mut posts = Vec::new();
        for row in &rows {
            posts.push(map_post_row(row)?);
        }
        Ok((posts, total))
    }

    pub async fn attachments_for_parent(&self, parent: i64) -> Result<Vec<Post>, sqlx::Error> {
        let sql = format!(
            "SELECT {cols} FROM {contents} c LEFT JOIN {users} u ON c.authorId = u.uid \
             WHERE c.type = 'attachment' AND c.parent = ? ORDER BY c.created ASC, c.cid ASC",
            cols = content_cols(self),
            contents = self.table("contents"),
            users = self.table("users"),
        );
        let rows = sqlx::query(&sql).bind(parent).fetch_all(&self.pool).await?;
        let mut posts = Vec::new();
        for row in &rows {
            posts.push(map_post_row(row)?);
        }
        Ok(posts)
    }

    pub async fn unattached_attachments(&self, author: Option<i64>) -> Result<Vec<Post>, sqlx::Error> {
        let mut sql = format!(
            "SELECT {cols} FROM {contents} c LEFT JOIN {users} u ON c.authorId = u.uid \
             WHERE c.type = 'attachment' AND c.parent = 0",
            cols = content_cols(self),
            contents = self.table("contents"),
            users = self.table("users"),
        );
        if author.is_some() {
            sql.push_str(" AND c.authorId = ?");
        }
        sql.push_str(" ORDER BY c.created DESC, c.cid DESC");
        let mut q = sqlx::query(&sql);
        if let Some(uid) = author {
            q = q.bind(uid);
        }
        let rows = q.fetch_all(&self.pool).await?;
        let mut posts = Vec::new();
        for row in &rows {
            posts.push(map_post_row(row)?);
        }
        Ok(posts)
    }

    pub async fn count_published_posts(&self, author: i64) -> Result<i64, sqlx::Error> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE type = 'post' AND status = 'publish' AND authorId = ?",
            self.table("contents")
        );
        let row = sqlx::query(&sql).bind(author).fetch_optional(&self.pool).await?;
        Ok(row.as_ref().map(|r| col_i64(r, "n").unwrap_or(0)).unwrap_or(0))
    }

    pub async fn count_approved_comments_for(&self, owner: i64) -> Result<i64, sqlx::Error> {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {} WHERE ownerId = ? AND status = 'approved'",
            self.table("comments")
        );
        let row = sqlx::query(&sql).bind(owner).fetch_optional(&self.pool).await?;
        Ok(row.as_ref().map(|r| col_i64(r, "n").unwrap_or(0)).unwrap_or(0))
    }

    pub async fn recent_published_posts(&self, author: i64, limit: i64) -> Result<Vec<Post>, sqlx::Error> {
        let sql = format!(
            "SELECT {cols} FROM {contents} c LEFT JOIN {users} u ON c.authorId = u.uid \
             WHERE c.type = 'post' AND c.status = 'publish' AND c.authorId = ? \
             ORDER BY c.created DESC, c.cid DESC LIMIT ?",
            cols = content_cols(self),
            contents = self.table("contents"),
            users = self.table("users"),
        );
        let rows = sqlx::query(&sql)
            .bind(author)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        let mut posts = Vec::new();
        for row in &rows {
            posts.push(map_post_row(row)?);
        }
        attach_terms(self, &mut posts).await?;
        Ok(posts)
    }

    pub async fn recent_comments_for(&self, owner: i64, limit: i64) -> Result<Vec<Comment>, sqlx::Error> {
        let sql = format!(
            "SELECT coid, cid, created, author, authorId, ownerId, mail, url, ip, text, type, status, parent \
             FROM {} WHERE ownerId = ? ORDER BY created DESC, coid DESC LIMIT ?",
            self.table("comments")
        );
        let rows = sqlx::query(&sql)
            .bind(owner)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.iter().map(map_comment_row).collect())
    }
}

#[derive(Clone)]
pub struct ManageFilter {
    pub kind: String,
    pub tab: String,
    pub author: Option<i64>,
    pub category: Option<i64>,
    pub keywords: String,
    pub page: i64,
    pub page_size: i64,
}

pub struct CommentFilter {
    pub status: String,
    pub cid: Option<i64>,
    pub author: Option<i64>,
    pub keywords: String,
    pub page: i64,
    pub page_size: i64,
}

enum SqlBind {
    I64(i64),
    Text(String),
}

pub struct EditorSave {
    pub input: ContentInput,
    pub fields: Option<FieldSave>,
    pub attachments: Option<Vec<i64>>,
    pub attachment_parent: i64,
    pub delete_revision_of: Option<i64>,
    pub actor_uid: i64,
    pub actor_is_editor: bool,
}

pub struct FieldSave {
    pub fields: Vec<FieldInput>,
    pub loaded: Vec<String>,
    pub loaded_submitted: bool,
}

#[derive(Debug)]
pub enum SaveError {
    Db(sqlx::Error),
    Invalid(&'static str),
}

impl From<sqlx::Error> for SaveError {
    fn from(value: sqlx::Error) -> Self {
        SaveError::Db(value)
    }
}

pub fn attachment_text(name: &str, path: &str, size: i64, ext: &str, mime: &str) -> String {
    crate::phpval::serialize_string_map(&[
        ("name", PhpValue::String(name.into())),
        ("path", PhpValue::String(path.into())),
        ("size", PhpValue::Int(size)),
        ("type", PhpValue::String(ext.into())),
        ("mime", PhpValue::String(mime.into())),
    ])
}

pub fn attachment_fields(text: &str) -> Option<(String, String, String)> {
    let file = parse_attachment(text)?;
    Some((file.name, file.path, file.mime))
}

pub struct AttachmentFile {
    pub name: String,
    pub path: String,
    pub size: i64,
    pub ext: String,
    pub mime: String,
    pub description: String,
}

pub fn parse_attachment(text: &str) -> Option<AttachmentFile> {
    let v = crate::phpval::parse_php(text).ok()?;
    let name = v.get_key("name")?.to_string_value()?;
    let path = v.get_key("path")?.to_string_value()?;
    let size = match v.get_key("size") {
        Some(PhpValue::Int(n)) => *n,
        Some(other) => other.to_string_value().and_then(|s| s.parse().ok()).unwrap_or(0),
        None => 0,
    };
    let ext = v
        .get_key("type")
        .and_then(|m| m.to_string_value())
        .unwrap_or_default();
    let mime = v
        .get_key("mime")
        .and_then(|m| m.to_string_value())
        .unwrap_or_else(|| "application/octet-stream".into());
    let description = v
        .get_key("description")
        .and_then(|m| m.to_string_value())
        .unwrap_or_default();
    Some(AttachmentFile {
        name,
        path,
        size,
        ext,
        mime,
        description,
    })
}

pub fn serialize_attachment(file: &AttachmentFile) -> String {
    crate::phpval::serialize_string_map(&[
        ("name", PhpValue::String(file.name.clone())),
        ("path", PhpValue::String(file.path.clone())),
        ("size", PhpValue::Int(file.size)),
        ("type", PhpValue::String(file.ext.clone())),
        ("mime", PhpValue::String(file.mime.clone())),
        ("description", PhpValue::String(file.description.clone())),
    ])
}

pub fn attachment_is_image(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "gif" | "png" | "tiff" | "bmp" | "webp" | "avif"
    )
}

pub fn attachment_markup(base: &str, text: &str) -> String {
    let Some((name, path, _mime)) = attachment_fields(text) else {
        return "<p>附件信息不完整</p>".into();
    };
    let url = format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    );
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let safe_url = crate::text::html_escape(&url);
    let safe_name = crate::text::html_escape(&name);
    let images = ["jpg", "jpeg", "gif", "png", "tiff", "bmp", "webp", "avif"];
    if images.contains(&ext.as_str()) {
        format!("<p><img src=\"{safe_url}\" alt=\"{safe_name}\"></p><p><a href=\"?download=1\">{safe_name}</a></p>")
    } else {
        format!("<p><a href=\"{safe_url}\">{safe_name}</a> <a href=\"?download=1\">下载</a></p>")
    }
}

fn normalize_status(status: &str) -> &str {
    match status {
        "publish" | "hidden" | "private" | "waiting" | "draft" => status,
        _ => "draft",
    }
}

fn trunc(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn empty_null(s: &str) -> Option<&str> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn clean_slug(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '/' | '?' | '#' | '&'))
        .take(140)
        .collect()
}

/// Typecho `Common::slugName`：保留字母、数字、下划线和横杠，其余字符当成分隔。
pub fn typecho_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut sep = false;
    for c in raw.trim().chars() {
        if c.is_alphanumeric() || c == '_' || c == '-' {
            if sep && !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
            sep = false;
            out.push(c);
        } else {
            sep = true;
        }
    }
    out.trim_matches(|c| c == '-' || c == '_')
        .chars()
        .take(128)
        .collect()
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if (c == '-' || c == '_') && !out.ends_with('-') {
            out.push('-');
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(120).collect()
}

async fn last_id(db: &Db, id: i64, table: &str, col: &str) -> Result<i64, sqlx::Error> {
    if id > 0 {
        return Ok(id);
    }
    let sql = format!(
        "SELECT MAX({col}) AS n FROM {}",
        db.table(table)
    );
    let row = sqlx::query(&sql).fetch_optional(&db.pool).await?;
    Ok(row
        .as_ref()
        .map(|r| col_i64(r, "n").unwrap_or(0))
        .unwrap_or(0))
}

async fn related_mids(db: &Db, cid: i64) -> Result<Vec<i64>, sqlx::Error> {
    let sql = format!(
        "SELECT mid FROM {} WHERE cid = ?",
        db.table("relationships")
    );
    let rows = sqlx::query(&sql).bind(cid).fetch_all(&db.pool).await?;
    Ok(rows
        .iter()
        .filter_map(|r| col_i64(r, "mid").ok())
        .collect())
}

async fn recount_meta(db: &Db, mid: i64) -> Result<(), sqlx::Error> {
    let sql = format!(
        "SELECT COUNT(*) AS n FROM {rel} r JOIN {contents} c ON r.cid = c.cid \
         WHERE r.mid = ? AND c.type = 'post' AND c.status = 'publish'",
        rel = db.table("relationships"),
        contents = db.table("contents"),
    );
    let row = sqlx::query(&sql).bind(mid).fetch_optional(&db.pool).await?;
    let n = row
        .as_ref()
        .map(|r| col_i64(r, "n").unwrap_or(0))
        .unwrap_or(0);
    let sql = format!("UPDATE {} SET count = ? WHERE mid = ?", db.table("metas"));
    sqlx::query(&sql)
        .bind(n)
        .bind(mid)
        .execute(&db.pool)
        .await?;
    Ok(())
}

async fn comment_cid(db: &Db, coid: i64) -> Result<Option<i64>, sqlx::Error> {
    let sql = format!(
        "SELECT cid FROM {} WHERE coid = ? LIMIT 1",
        db.table("comments")
    );
    let row = sqlx::query(&sql).bind(coid).fetch_optional(&db.pool).await?;
    Ok(row.and_then(|r| col_i64(&r, "cid").ok()))
}

async fn refresh_comment_count(db: &Db, cid: i64) -> Result<(), sqlx::Error> {
    let sql = format!(
        "SELECT COUNT(*) AS n FROM {} WHERE status = 'approved' AND cid = ?",
        db.table("comments")
    );
    let row = sqlx::query(&sql).bind(cid).fetch_optional(&db.pool).await?;
    let n = row
        .as_ref()
        .map(|r| col_i64(r, "n").unwrap_or(0))
        .unwrap_or(0);
    let sql = format!(
        "UPDATE {} SET commentsNum = ? WHERE cid = ?",
        db.table("contents")
    );
    sqlx::query(&sql)
        .bind(n)
        .bind(cid)
        .execute(&db.pool)
        .await?;
    Ok(())
}

async fn scalar(db: &Db, sql: &str, cid: i64, extra: Option<&str>) -> Result<i64, sqlx::Error> {
    let mut q = sqlx::query(sql).bind(cid);
    if let Some(extra) = extra {
        q = q.bind(extra);
    }
    let row = q.fetch_optional(&db.pool).await?;
    Ok(row
        .as_ref()
        .map(|r| col_i64(r, "n").unwrap_or(0))
        .unwrap_or(0))
}

fn content_cols(db: &Db) -> String {
    let order = db.order_col();
    format!(
        "c.cid, c.title, c.slug, c.created, c.modified, c.text, c.{order} AS sort_order, \
         c.authorId, c.template, c.type, c.status, c.password, c.commentsNum, \
         c.allowComment, c.allowPing, c.allowFeed, c.parent, \
         u.screenName AS screen_name, u.name AS user_name, u.mail AS user_mail, u.url AS user_url"
    )
}

fn map_post_row(row: &sqlx::any::AnyRow) -> Result<Post, sqlx::Error> {
    use std::collections::HashMap;
    Ok(Post {
        cid: col_i64(row, "cid")?,
        title: col_str(row, "title"),
        slug: col_str(row, "slug"),
        created: col_i64(row, "created")?,
        modified: col_i64(row, "modified")?,
        text: col_str(row, "text"),
        sort_order: col_i64(row, "sort_order")?,
        author_id: col_i64(row, "authorId")?,
        template: col_str(row, "template"),
        kind: col_str(row, "type"),
        status: col_str(row, "status"),
        password: col_str(row, "password"),
        comments_num: col_i64(row, "commentsNum")?,
        allow_comment: is_yes(&col_str(row, "allowComment")),
        allow_ping: is_yes(&col_str(row, "allowPing")),
        allow_feed: is_yes(&col_str(row, "allowFeed")),
        parent: col_i64(row, "parent")?,
        author_screen: col_str(row, "screen_name"),
        author_name: col_str(row, "user_name"),
        author_mail: col_str(row, "user_mail"),
        author_url: col_str(row, "user_url"),
        categories: Vec::new(),
        tags: Vec::new(),
        fields: HashMap::new(),
        views: 0,
    })
}

fn map_meta_row(row: &sqlx::any::AnyRow) -> Result<Meta, sqlx::Error> {
    Ok(Meta {
        mid: col_i64(row, "mid")?,
        name: col_str(row, "name"),
        slug: col_str(row, "slug"),
        kind: col_str(row, "type"),
        description: col_str(row, "description"),
        count: col_i64(row, "count")?,
        sort_order: col_i64(row, "sort_order")?,
        parent: col_i64(row, "parent")?,
    })
}

fn map_comment_row(row: &sqlx::any::AnyRow) -> Comment {
    Comment {
        coid: col_i64(row, "coid").unwrap_or(0),
        cid: col_i64(row, "cid").unwrap_or(0),
        created: col_i64(row, "created").unwrap_or(0),
        author: col_str(row, "author"),
        author_id: col_i64(row, "authorId").unwrap_or(0),
        owner_id: col_i64(row, "ownerId").unwrap_or(0),
        mail: col_str(row, "mail"),
        url: col_str(row, "url"),
        ip: col_str(row, "ip"),
        agent: col_str(row, "agent"),
        text: col_str(row, "text"),
        kind: col_str(row, "type"),
        status: col_str(row, "status"),
        parent: col_i64(row, "parent").unwrap_or(0),
    }
}

/// 撰写页「引用通告」文本框：一行一个 http(s) 地址，去掉空行和重复。
/// 原版在发布时向这些地址发 HTTP ping。这里只解析，不发起请求。
pub fn trackback_targets(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.split(['\r', '\n']) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !(line.starts_with("http://") || line.starts_with("https://")) {
            continue;
        }
        if out.iter().any(|seen| seen == line) {
            continue;
        }
        out.push(line.to_string());
    }
    out
}

/// 字段名沿用 Typecho 的宽松规则：非空、不超过 150 字符、不含控制字符。
/// 允许旧库中已经存在的连字符/点/中文等名称，避免编辑标题时误拒整篇保存。
pub fn field_name_ok(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.chars().count() <= 150
        && !name.chars().any(|c| c.is_control())
}

async fn count_where(db: &Db, sql: &str, uid: i64) -> Result<i64, sqlx::Error> {
    let row = sqlx::query(sql).bind(uid).fetch_optional(&db.pool).await?;
    Ok(row
        .as_ref()
        .map(|r| col_i64(r, "n").unwrap_or(0))
        .unwrap_or(0))
}

fn float_cast(dialect: &crate::db::Dialect) -> &'static str {
    match dialect {
        crate::db::Dialect::Mysql => "CAST(float_value AS CHAR)",
        crate::db::Dialect::Sqlite => "CAST(float_value AS TEXT)",
    }
}

#[cfg(test)]
mod tests {
    use super::{field_name_ok, float_cast, like_pattern, trackback_targets};

    #[test]
    fn float_cast_uses_real_mysql_target_type() {
        assert_eq!(
            float_cast(&crate::db::Dialect::Mysql),
            "CAST(float_value AS CHAR)"
        );
        assert_eq!(
            float_cast(&crate::db::Dialect::Sqlite),
            "CAST(float_value AS TEXT)"
        );
    }

    #[test]
    fn field_names_allow_legacy_typecho_names() {
        for ok in ["title", "seo-title", "a.b", "封面", "_x1", "A B"] {
            assert!(field_name_ok(ok), "{ok}");
        }
        for bad in ["", "   ", "a\nb", "a\0b"] {
            assert!(!field_name_ok(bad), "{bad:?}");
        }
        let too_long = "a".repeat(151);
        assert!(!field_name_ok(&too_long));
    }

    #[test]
    fn like_pattern_escapes_with_exclamation_not_mysql_backslash() {
        assert_eq!(like_pattern("50%_a!b"), "%50!%!_a!!b%");
        assert!(!like_pattern("_").contains('\\'));
    }

    #[test]
    fn trackback_keeps_unique_http_lines() {
        let raw = "\nhttps://a.example/tb\nftp://skip\nhttps://a.example/tb\nhttp://b.example\n";
        assert_eq!(
            trackback_targets(raw),
            vec![
                "https://a.example/tb".to_string(),
                "http://b.example".to_string()
            ]
        );
    }
}

type WriteTx<'a> = sqlx::Transaction<'a, sqlx::Any>;

fn stored_kind(kind: &str) -> &str {
    match kind {
        "page" | "attachment" | "post" | "post_draft" | "page_draft" => kind,
        _ => "post",
    }
}

async fn save_content_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    input: &ContentInput,
) -> Result<i64, sqlx::Error> {
    let now = chrono::Utc::now().timestamp();
    let title = trunc(&input.title, 150);
    let password = trunc(&input.password, 32);
    let kind = stored_kind(&input.kind);
    let status = normalize_status(&input.status);
    let yes = |b: bool| if b { "1" } else { "0" };
    let order = db.order_col();
    let cid = if let Some(cid) = input.cid {
        let sql = format!(
            "UPDATE {} SET title = ?, slug = ?, created = ?, modified = ?, text = ?, {order} = ?, \
             authorId = ?, type = ?, status = ?, password = ?, allowComment = ?, allowPing = ?, \
             allowFeed = ?, parent = ? WHERE cid = ?",
            db.table("contents")
        );
        let done = sqlx::query(&sql)
            .bind(&title)
            .bind(trunc(&input.slug, 150))
            .bind(input.created)
            .bind(now)
            .bind(&input.text)
            .bind(input.sort_order)
            .bind(input.author_id)
            .bind(kind)
            .bind(status)
            .bind(empty_null(&password))
            .bind(yes(input.allow_comment))
            .bind(yes(input.allow_ping))
            .bind(yes(input.allow_feed))
            .bind(input.parent)
            .bind(cid)
            .execute(&mut **tx)
            .await?;
        if done.rows_affected() == 0 {
            // MySQL 默认 affected rows 对“值未变化”的 UPDATE 返回 0，不能据此判不存在；
            // 只有记录确实不存在（被并发删除）才报错。
            let exists_sql = format!("SELECT cid FROM {} WHERE cid = ?", db.table("contents"));
            let exists = sqlx::query(&exists_sql)
                .bind(cid)
                .fetch_optional(&mut **tx)
                .await?;
            if exists.is_none() {
                return Err(sqlx::Error::RowNotFound);
            }
        }
        cid
    } else {
        let sql = format!(
            "INSERT INTO {} (title, slug, created, modified, text, {order}, authorId, template, type, status, password, commentsNum, allowComment, allowPing, allowFeed, parent) \
             VALUES (?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, 0, ?, ?, ?, ?)",
            db.table("contents")
        );
        let slug = if input.slug.trim().is_empty() {
            format!("tmp-{now}")
        } else {
            trunc(&input.slug, 150)
        };
        let res = sqlx::query(&sql)
            .bind(&title)
            .bind(&slug)
            .bind(input.created)
            .bind(now)
            .bind(&input.text)
            .bind(input.sort_order)
            .bind(input.author_id)
            .bind(kind)
            .bind(status)
            .bind(empty_null(&password))
            .bind(yes(input.allow_comment))
            .bind(yes(input.allow_ping))
            .bind(yes(input.allow_feed))
            .bind(input.parent)
            .execute(&mut **tx)
            .await?;
        last_id_tx(db, tx, res.last_insert_id().unwrap_or(0), "contents", "cid").await?
    };
    let slug = unique_slug_tx(db, tx, cid, &input.slug, &title).await?;
    let sql = format!("UPDATE {} SET slug = ? WHERE cid = ?", db.table("contents"));
    sqlx::query(&sql)
        .bind(&slug)
        .bind(cid)
        .execute(&mut **tx)
        .await?;
    if kind != "attachment" {
        replace_terms_tx(db, tx, cid, &input.categories, &input.tags).await?;
    }
    Ok(cid)
}

async fn last_id_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    id: i64,
    table: &str,
    col: &str,
) -> Result<i64, sqlx::Error> {
    if id > 0 {
        return Ok(id);
    }
    let sql = format!("SELECT MAX({col}) AS n FROM {}", db.table(table));
    let row = sqlx::query(&sql).fetch_optional(&mut **tx).await?;
    Ok(row
        .as_ref()
        .map(|r| col_i64(r, "n").unwrap_or(0))
        .unwrap_or(0))
}

async fn unique_slug_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    cid: i64,
    wanted: &str,
    title: &str,
) -> Result<String, sqlx::Error> {
    let base = {
        let raw = if wanted.trim().is_empty() {
            slugify(title)
        } else {
            clean_slug(wanted)
        };
        if raw.is_empty() {
            cid.to_string()
        } else {
            raw
        }
    };
    let mut candidate = trunc(&base, 140);
    for n in 0..20 {
        if n > 0 {
            candidate = trunc(&format!("{base}-{cid}"), 150);
        }
        let sql = format!(
            "SELECT cid FROM {} WHERE slug = ? AND cid <> ? LIMIT 1",
            db.table("contents")
        );
        let row = sqlx::query(&sql)
            .bind(&candidate)
            .bind(cid)
            .fetch_optional(&mut **tx)
            .await?;
        if row.is_none() {
            return Ok(candidate);
        }
    }
    Ok(cid.to_string())
}

async fn replace_terms_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    cid: i64,
    categories: &[i64],
    tags: &[String],
) -> Result<(), sqlx::Error> {
    let old = related_mids_tx(db, tx, cid).await?;
    let sql = format!("DELETE FROM {} WHERE cid = ?", db.table("relationships"));
    sqlx::query(&sql).bind(cid).execute(&mut **tx).await?;
    let mut mids = categories.to_vec();
    for name in tags {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let mid = if let Some(mid) = meta_by_name_tx(db, tx, "tag", name).await? {
            mid
        } else {
            save_tag_tx(db, tx, name).await?
        };
        if !mids.contains(&mid) {
            mids.push(mid);
        }
    }
    for mid in &mids {
        let sql = format!(
            "INSERT INTO {} (cid, mid) VALUES (?, ?)",
            db.table("relationships")
        );
        sqlx::query(&sql)
            .bind(cid)
            .bind(mid)
            .execute(&mut **tx)
            .await?;
    }
    let mut touch = old;
    for mid in mids {
        if !touch.contains(&mid) {
            touch.push(mid);
        }
    }
    for mid in touch {
        recount_meta_tx(db, tx, mid).await?;
    }
    Ok(())
}

async fn related_mids_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    cid: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    let sql = format!("SELECT mid FROM {} WHERE cid = ?", db.table("relationships"));
    let rows = sqlx::query(&sql).bind(cid).fetch_all(&mut **tx).await?;
    Ok(rows
        .iter()
        .filter_map(|r| col_i64(r, "mid").ok())
        .collect())
}

async fn meta_by_name_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    kind: &str,
    name: &str,
) -> Result<Option<i64>, sqlx::Error> {
    let sql = format!(
        "SELECT mid FROM {} WHERE type = ? AND name = ? LIMIT 1",
        db.table("metas")
    );
    let row = sqlx::query(&sql)
        .bind(kind)
        .bind(name)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row.and_then(|r| col_i64(&r, "mid").ok()))
}

async fn save_tag_tx(db: &Db, tx: &mut WriteTx<'_>, name: &str) -> Result<i64, sqlx::Error> {
    let name = trunc(name, 150);
    let slug = {
        let raw = slugify(&name);
        if raw.is_empty() {
            format!("m-{}", chrono::Utc::now().timestamp())
        } else {
            trunc(&raw, 150)
        }
    };
    let order = db.order_col();
    let sql = format!(
        "INSERT INTO {} (name, slug, type, description, count, {order}, parent) VALUES (?, ?, 'tag', '', 0, 0, 0)",
        db.table("metas")
    );
    let res = sqlx::query(&sql)
        .bind(&name)
        .bind(&slug)
        .execute(&mut **tx)
        .await?;
    last_id_tx(db, tx, res.last_insert_id().unwrap_or(0), "metas", "mid").await
}

async fn recount_meta_tx(db: &Db, tx: &mut WriteTx<'_>, mid: i64) -> Result<(), sqlx::Error> {
    let sql = format!(
        "SELECT COUNT(*) AS n FROM {rel} r JOIN {contents} c ON r.cid = c.cid \
         WHERE r.mid = ? AND c.type = 'post' AND c.status = 'publish'",
        rel = db.table("relationships"),
        contents = db.table("contents"),
    );
    let row = sqlx::query(&sql).bind(mid).fetch_optional(&mut **tx).await?;
    let n = row
        .as_ref()
        .map(|r| col_i64(r, "n").unwrap_or(0))
        .unwrap_or(0);
    let sql = format!("UPDATE {} SET count = ? WHERE mid = ?", db.table("metas"));
    sqlx::query(&sql)
        .bind(n)
        .bind(mid)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub fn validate_fields(fields: &[FieldInput]) -> Result<(), SaveError> {
    for field in fields {
        if field.name.trim().is_empty() {
            continue;
        }
        if !field_name_ok(field.name.trim()) {
            return Err(SaveError::Invalid("字段名不合法"));
        }
        match field.kind.as_str() {
            "int" => {
                field
                    .value
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| SaveError::Invalid("整数字段无法解析"))?;
            }
            "float" => {
                field
                    .value
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| SaveError::Invalid("小数字段无法解析"))?;
            }
            "json" => {
                serde_json::from_str::<serde_json::Value>(field.value.trim())
                    .map_err(|_| SaveError::Invalid("JSON 字段无法解析"))?;
            }
            _ => {}
        }
    }
    Ok(())
}

async fn apply_fields_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    cid: i64,
    fields: &[FieldInput],
    loaded: &[String],
    loaded_submitted: bool,
) -> Result<(), SaveError> {
    validate_fields(fields)?;
    let mysql = db.dialect == crate::db::Dialect::Mysql;
    let mut kept = Vec::new();
    for field in fields {
        let name = field.name.trim();
        if name.is_empty() {
            continue;
        }
        kept.push(name.to_string());
        let kind = match field.kind.as_str() {
            "int" | "float" | "json" => field.kind.as_str(),
            _ => "str",
        };
        let (str_value, int_value, float_value) = match kind {
            "int" => (
                None,
                field.value.trim().parse::<i64>().unwrap_or(0),
                0.0,
            ),
            "float" => (
                None,
                0,
                field.value.trim().parse::<f64>().unwrap_or(0.0),
            ),
            "json" => (Some(field.value.trim().to_string()), 0, 0.0),
            _ => (Some(field.value.clone()), 0, 0.0),
        };
        // MySQL 默认排序规则大小写不敏感：命中原字段后用 SET name 规范大小写，
        // 避免后续按精确大小写判断“已删除”时把刚更新的字段删掉。
        let exists_sql = if mysql {
            format!(
                "SELECT name FROM {} WHERE cid = ? AND LOWER(name) = LOWER(?) LIMIT 1",
                db.table("fields")
            )
        } else {
            format!(
                "SELECT name FROM {} WHERE cid = ? AND name = ? LIMIT 1",
                db.table("fields")
            )
        };
        let exists = sqlx::query(&exists_sql)
            .bind(cid)
            .bind(name)
            .fetch_optional(&mut **tx)
            .await?;
        if let Some(row) = exists {
            let stored_name = col_str(&row, "name");
            if mysql {
                let sql = format!(
                    "UPDATE {} SET name = ?, type = ?, str_value = ?, int_value = ?, float_value = ? WHERE cid = ? AND name = ?",
                    db.table("fields")
                );
                sqlx::query(&sql)
                    .bind(trunc(name, 150))
                    .bind(kind)
                    .bind(str_value)
                    .bind(int_value)
                    .bind(float_value)
                    .bind(cid)
                    .bind(&stored_name)
                    .execute(&mut **tx)
                    .await?;
                // 记录旧存储名：MySQL 排序规则可能把重音/大小写不同的两个名字视为同一行，
                // 后续按 loaded 清理时不能把这个刚更新的字段删掉。
                kept.push(stored_name);
            } else {
                let sql = format!(
                    "UPDATE {} SET type = ?, str_value = ?, int_value = ?, float_value = ? WHERE cid = ? AND name = ?",
                    db.table("fields")
                );
                sqlx::query(&sql)
                    .bind(kind)
                    .bind(str_value)
                    .bind(int_value)
                    .bind(float_value)
                    .bind(cid)
                    .bind(name)
                    .execute(&mut **tx)
                    .await?;
            }
        } else {
            let sql = format!(
                "INSERT INTO {} (cid, name, type, str_value, int_value, float_value) VALUES (?, ?, ?, ?, ?, ?)",
                db.table("fields")
            );
            sqlx::query(&sql)
                .bind(cid)
                .bind(trunc(name, 150))
                .bind(kind)
                .bind(str_value)
                .bind(int_value)
                .bind(float_value)
                .execute(&mut **tx)
                .await?;
        }
    }
    if loaded_submitted {
        for name in loaded {
            let still_kept = if mysql {
                kept.iter().any(|kept_name| kept_name.eq_ignore_ascii_case(name))
            } else {
                kept.iter().any(|kept_name| kept_name == name)
            };
            if still_kept {
                continue;
            }
            let sql = format!(
                "DELETE FROM {} WHERE cid = ? AND name = ?",
                db.table("fields")
            );
            sqlx::query(&sql)
                .bind(cid)
                .bind(name)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

async fn attach_files_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    parent: i64,
    ids: &[i64],
    actor_uid: i64,
    actor_is_editor: bool,
) -> Result<(), sqlx::Error> {
    let order = db.order_col();
    for (index, cid) in ids.iter().enumerate() {
        // 非编辑只能挂自己的、尚未归档或已属于本文的附件；越权/不存在让整个保存回滚。
        // 先查归属再 UPDATE：MySQL 对值未变化的 UPDATE 返回 0 affected rows，不能拿它判越权。
        // 非编辑允许：① 附件本来就挂在本文章（即使是编辑上传的，作者编辑时需保留）；② 自己上传且尚未归档的附件。
        let check = if actor_is_editor {
            format!(
                "SELECT cid FROM {} WHERE cid = ? AND type = 'attachment'",
                db.table("contents")
            )
        } else {
            format!(
                "SELECT cid FROM {} WHERE cid = ? AND type = 'attachment' AND (parent = ? OR (authorId = ? AND parent = 0))",
                db.table("contents")
            )
        };
        let mut q = sqlx::query(&check).bind(cid);
        if !actor_is_editor {
            q = q.bind(parent).bind(actor_uid);
        }
        if q.fetch_optional(&mut **tx).await?.is_none() {
            return Err(sqlx::Error::Protocol("附件不存在或无权操作".into()));
        }
        let sql = if actor_is_editor {
            format!(
                "UPDATE {} SET parent = ?, status = 'publish', {order} = ? WHERE cid = ? AND type = 'attachment'",
                db.table("contents")
            )
        } else {
            format!(
                "UPDATE {} SET parent = ?, status = 'publish', {order} = ? WHERE cid = ? AND type = 'attachment' AND (parent = ? OR (authorId = ? AND parent = 0))",
                db.table("contents")
            )
        };
        let mut q = sqlx::query(&sql).bind(parent).bind((index as i64) + 1).bind(cid);
        if !actor_is_editor {
            q = q.bind(parent).bind(actor_uid);
        }
        q.execute(&mut **tx).await?;
    }
    Ok(())
}

async fn delete_revision_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    parent: i64,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        "SELECT cid FROM {} WHERE parent = ? AND (type = 'post_draft' OR type = 'page_draft') ORDER BY cid DESC LIMIT 1",
        db.table("contents")
    );
    let row = sqlx::query(&sql).bind(parent).fetch_optional(&mut **tx).await?;
    let Some(revision) = row.and_then(|r| col_i64(&r, "cid").ok()) else {
        return Ok(());
    };
    delete_revision_cid_tx(db, tx, parent, revision).await
}

/// 精确删除指定修订稿（必须确实挂在 parent 下且是 draft 类型），连同它的关系和评论一并清理。
async fn delete_revision_cid_tx(
    db: &Db,
    tx: &mut WriteTx<'_>,
    parent: i64,
    revision: i64,
) -> Result<(), sqlx::Error> {
    let exists = format!(
        "SELECT cid FROM {} WHERE cid = ? AND parent = ? AND (type = 'post_draft' OR type = 'page_draft')",
        db.table("contents")
    );
    let found = sqlx::query(&exists)
        .bind(revision)
        .bind(parent)
        .fetch_optional(&mut **tx)
        .await?;
    if found.is_none() {
        return Ok(());
    }
    let mids = related_mids_tx(db, tx, revision).await?;
    for table in ["relationships", "comments", "fields", "contents"] {
        let sql = format!("DELETE FROM {} WHERE cid = ?", db.table(table));
        sqlx::query(&sql).bind(revision).execute(&mut **tx).await?;
    }
    for mid in mids {
        recount_meta_tx(db, tx, mid).await?;
    }
    Ok(())
}

fn manage_where(db: &Db, filter: &ManageFilter) -> (String, Vec<SqlBind>) {
    let draft = format!("{}_draft", filter.kind);
    let mut sql = String::from("(c.type = ? OR c.type = ?)");
    let mut binds = vec![SqlBind::Text(filter.kind.clone()), SqlBind::Text(draft.clone())];
    match filter.tab.as_str() {
        "draft" => {
            sql.push_str(" AND (c.status = 'draft' OR c.type = ?)");
            binds.push(SqlBind::Text(draft));
        }
        "waiting" => sql.push_str(" AND c.type = ? AND c.status = 'waiting' AND c.type NOT LIKE '%_draft'"),
        _ => sql.push_str(
            " AND c.type = ? AND c.status <> 'waiting' AND c.status <> 'draft' AND c.type NOT LIKE '%_draft'",
        ),
    }
    if filter.tab != "draft" {
        binds.push(SqlBind::Text(filter.kind.clone()));
    }
    if let Some(uid) = filter.author {
        sql.push_str(" AND c.authorId = ?");
        binds.push(SqlBind::I64(uid));
    }
    if let Some(mid) = filter.category {
        sql.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM {} r WHERE r.cid = c.cid AND r.mid = ?)",
            db.table("relationships")
        ));
        binds.push(SqlBind::I64(mid));
    }
    push_keywords(&mut sql, &mut binds, "c.title", &filter.keywords);
    (sql, binds)
}

fn comment_where(filter: &CommentFilter) -> (String, Vec<SqlBind>) {
    let mut sql = String::from("c.status = ?");
    let mut binds = vec![SqlBind::Text(filter.status.clone())];
    if let Some(cid) = filter.cid {
        sql.push_str(" AND c.cid = ?");
        binds.push(SqlBind::I64(cid));
    }
    if let Some(uid) = filter.author {
        sql.push_str(" AND COALESCE(p.authorId, c.ownerId) = ?");
        binds.push(SqlBind::I64(uid));
    }
    let words: Vec<&str> = filter.keywords.split_whitespace().collect();
    if !words.is_empty() {
        sql.push_str(" AND ((");
        for (i, word) in words.iter().enumerate() {
            if i > 0 {
                sql.push_str(" AND ");
            }
            sql.push_str("LOWER(c.text) LIKE ? ESCAPE '!'");
            binds.push(SqlBind::Text(like_pattern(word)));
        }
        sql.push_str(") OR (");
        for (i, word) in words.iter().enumerate() {
            if i > 0 {
                sql.push_str(" AND ");
            }
            sql.push_str("LOWER(c.author) LIKE ? ESCAPE '!'");
            binds.push(SqlBind::Text(like_pattern(word)));
        }
        sql.push_str("))");
    }
    (sql, binds)
}

fn push_keywords(sql: &mut String, binds: &mut Vec<SqlBind>, column: &str, keywords: &str) {
    for word in keywords.split_whitespace() {
        sql.push_str(&format!(" AND LOWER({column}) LIKE ? ESCAPE '!'"));
        binds.push(SqlBind::Text(like_pattern(word)));
    }
}

fn like_pattern(word: &str) -> String {
    let mut out = String::from("%");
    for ch in word.to_lowercase().chars() {
        if matches!(ch, '%' | '_' | '!') {
            out.push('!');
        }
        out.push(ch);
    }
    out.push('%');
    out
}

fn bind_value<'q>(
    query: sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments<'q>>,
    bind: &'q SqlBind,
) -> sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments<'q>> {
    match bind {
        SqlBind::I64(v) => query.bind(*v),
        SqlBind::Text(v) => query.bind(v.as_str()),
    }
}

async fn fetch_count(db: &Db, sql: &str, binds: &[SqlBind]) -> Result<i64, sqlx::Error> {
    let mut q = sqlx::query(sql);
    for bind in binds {
        q = bind_value(q, bind);
    }
    let row = q.fetch_optional(&db.pool).await?;
    Ok(row.as_ref().map(|r| col_i64(r, "n").unwrap_or(0)).unwrap_or(0))
}

async fn attach_terms(db: &Db, posts: &mut [Post]) -> Result<(), sqlx::Error> {
    if posts.is_empty() {
        return Ok(());
    }
    let marks = vec!["?"; posts.len()].join(",");
    let order = db.order_col();
    let sql = format!(
        "SELECT r.cid AS rel_cid, m.mid, m.name, m.slug, m.type, m.description, m.count, \
         m.{order} AS sort_order, m.parent FROM {rel} r JOIN {metas} m ON r.mid = m.mid \
         WHERE r.cid IN ({marks})",
        rel = db.table("relationships"),
        metas = db.table("metas"),
    );
    let mut q = sqlx::query(&sql);
    for p in posts.iter() {
        q = q.bind(p.cid);
    }
    let rows = q.fetch_all(&db.pool).await?;
    for row in &rows {
        let cid = col_i64(row, "rel_cid").unwrap_or(0);
        let meta = map_meta_row(row)?;
        if let Some(post) = posts.iter_mut().find(|p| p.cid == cid) {
            if meta.kind == "category" {
                post.categories.push(meta);
            } else if meta.kind == "tag" {
                post.tags.push(meta);
            }
        }
    }
    Ok(())
}
