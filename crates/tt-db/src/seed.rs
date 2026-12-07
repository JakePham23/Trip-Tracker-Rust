//! Embedded canonical seed dataset loader (`rust/assets/seed-data.json`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use crate::DbError;

pub const SEED_DATA_JSON: &str = include_str!("../assets/seed-data.json");
pub const SEED_DETAILS_JSON: &str = include_str!("../assets/seed-details.json");

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedDataset {
    pub regions: Vec<Value>,
    pub places: Vec<Value>,
    pub tags: Vec<Value>,
    pub guest_seed_payload: Value,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SeedSummary {
    pub regions_upserted: usize,
    pub places_upserted: usize,
    pub tags_upserted: usize,
    pub contents_upserted: usize,
    pub facts_upserted: usize,
    pub events_upserted: usize,
    pub sources_upserted: usize,
}

pub fn load_embedded_seed() -> Result<SeedDataset, DbError> {
    Ok(serde_json::from_str(SEED_DATA_JSON)?)
}

pub fn load_embedded_details() -> Result<Vec<Value>, DbError> {
    Ok(serde_json::from_str(SEED_DETAILS_JSON)?)
}

pub async fn seed_system_data(pool: &PgPool) -> Result<SeedSummary, DbError> {
    let seed = load_embedded_seed()?;

    let mut regions_upserted = 0usize;
    for r in seed.regions {
        let id = r["id"].as_str().unwrap_or_default().to_string();
        let name = r["name"].as_str().unwrap_or_default().to_string();
        let merged_name = r["mergedName"].as_str().map(str::to_string);
        let aka = r["aka"].as_str().map(str::to_string);
        let note = r["note"].as_str().map(str::to_string);
        if id.is_empty() || name.is_empty() {
            continue;
        }
        sqlx::query(
            r#"
            INSERT INTO "regions" ("id", "owner_id", "scope", "name", "merged_name", "aka", "note")
            VALUES ($1, NULL, 'system', $2, $3, $4, $5)
            ON CONFLICT ("id") DO UPDATE SET
              "name" = EXCLUDED."name",
              "merged_name" = EXCLUDED."merged_name",
              "aka" = EXCLUDED."aka",
              "note" = EXCLUDED."note",
              "updated_at" = now()
            "#,
        )
        .bind(id)
        .bind(name)
        .bind(merged_name)
        .bind(aka)
        .bind(note)
        .execute(pool)
        .await?;
        regions_upserted += 1;
    }

    let mut places_upserted = 0usize;
    for p in seed.places {
        let id = p["id"].as_str().unwrap_or_default().to_string();
        let region_id = p["regionId"].as_str().unwrap_or_default().to_string();
        let name = p["name"].as_str().unwrap_or_default().to_string();
        let area = p["area"].as_str().unwrap_or_default().to_string();
        let category = p["category"].as_str().unwrap_or("visit").to_string();
        let description = p["description"].as_str().unwrap_or("").to_string();
        let map_query = p["mapQuery"].as_str().unwrap_or(&name).to_string();
        let price_range = p["priceRange"].as_str().map(str::to_string);
        let best_time = p["bestTime"].as_str().map(str::to_string);
        let duration_min = p["durationMin"].as_i64().unwrap_or(60) as i32;
        let tags_val = if p["tags"].is_array() {
            p["tags"].clone()
        } else {
            Value::Array(vec![])
        };
        let hot = p["hot"].as_bool().unwrap_or(false);
        let note = p["note"].as_str().map(str::to_string);
        let lat = p["lat"].as_f64();
        let lng = p["lng"].as_f64();
        if id.is_empty() || region_id.is_empty() || name.is_empty() {
            continue;
        }
        sqlx::query(
            r#"
            INSERT INTO "places" (
              "id", "region_id", "owner_id", "scope", "name", "area", "category",
              "description", "map_query", "price_range", "best_time", "duration_min",
              "tags", "hot", "note", "lat", "lng"
            )
            VALUES ($1, $2, NULL, 'system', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
            ON CONFLICT ("id") DO UPDATE SET
              "region_id" = EXCLUDED."region_id",
              "name" = EXCLUDED."name",
              "area" = EXCLUDED."area",
              "category" = EXCLUDED."category",
              "description" = EXCLUDED."description",
              "map_query" = EXCLUDED."map_query",
              "price_range" = EXCLUDED."price_range",
              "best_time" = EXCLUDED."best_time",
              "duration_min" = EXCLUDED."duration_min",
              "tags" = EXCLUDED."tags",
              "hot" = EXCLUDED."hot",
              "note" = EXCLUDED."note",
              "lat" = EXCLUDED."lat",
              "lng" = EXCLUDED."lng",
              "updated_at" = now()
            "#,
        )
        .bind(id)
        .bind(region_id)
        .bind(name)
        .bind(area)
        .bind(category)
        .bind(description)
        .bind(map_query)
        .bind(price_range)
        .bind(best_time)
        .bind(duration_min)
        .bind(tags_val)
        .bind(hot)
        .bind(note)
        .bind(lat)
        .bind(lng)
        .execute(pool)
        .await?;
        places_upserted += 1;
    }

    let mut tags_upserted = 0usize;
    for t in seed.tags {
        let id = t["id"].as_str().unwrap_or_default().to_string();
        let slug = t["slug"].as_str().unwrap_or_default().to_string();
        let name = t["name"].as_str().unwrap_or_default().to_string();
        let tag_type = t["tagType"].as_str().unwrap_or("topic").to_string();
        let description = t["description"].as_str().map(str::to_string);
        let icon = t["icon"].as_str().map(str::to_string);
        let sort_order = t["sortOrder"].as_i64().unwrap_or(100) as i32;
        if id.is_empty() || slug.is_empty() || name.is_empty() {
            continue;
        }
        sqlx::query(
            r#"
            INSERT INTO "tags" ("id", "slug", "name", "tag_type", "description", "icon", "is_system", "sort_order")
            VALUES ($1, $2, $3, $4, $5, $6, true, $7)
            ON CONFLICT ("id") DO UPDATE SET
              "slug" = EXCLUDED."slug",
              "name" = EXCLUDED."name",
              "tag_type" = EXCLUDED."tag_type",
              "description" = EXCLUDED."description",
              "icon" = EXCLUDED."icon",
              "is_system" = true,
              "sort_order" = EXCLUDED."sort_order"
            "#,
        )
        .bind(id)
        .bind(slug)
        .bind(name)
        .bind(tag_type)
        .bind(description)
        .bind(icon)
        .bind(sort_order)
        .execute(pool)
        .await?;
        tags_upserted += 1;
    }

    // Populate search_text for regions and places so search queries match fast & accurately.
    sqlx::query(
        r#"
        UPDATE "regions"
        SET "search_text" = lower(unaccent(
          coalesce("name", '') || ' ' || coalesce("merged_name", '') || ' ' || coalesce("aka", '')
        ))
        WHERE "scope" = 'system'
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        UPDATE "places"
        SET "search_text" = lower(unaccent(
          coalesce("name", '') || ' ' || coalesce("area", '') || ' ' || coalesce("description", '') || ' ' || coalesce("tags"::text, '')
        ))
        WHERE "scope" = 'system'
        "#,
    )
    .execute(pool)
    .await?;

    let details = load_embedded_details()?;
    let mut sources_upserted = 0usize;
    let mut facts_upserted = 0usize;
    let mut events_upserted = 0usize;
    let mut contents_upserted = 0usize;

    for d in details {
        let place_id = d["placeId"].as_str().unwrap_or_default().to_string();
        if place_id.is_empty() {
            continue;
        }
        let short_pid = place_id.strip_prefix("sys-place-").unwrap_or(&place_id);

        if let Some(sources) = d["sources"].as_array() {
            for (idx, src) in sources.iter().enumerate() {
                let sid = src["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("src-{short_pid}-{}", idx + 1));
                let kind = src["kind"].as_str().unwrap_or("official").to_string();
                let url = src["url"].as_str().unwrap_or("").to_string();
                let title = src["title"].as_str().unwrap_or("").to_string();
                if url.is_empty() || title.is_empty() {
                    continue;
                }
                let license = src["license"].as_str().map(str::to_string);
                let content_hash = src["contentHash"].as_str().map(str::to_string);
                sqlx::query(
                    r#"
                    INSERT INTO "place_sources" ("id", "place_id", "kind", "url", "title", "license", "content_hash")
                    VALUES ($1, $2, $3, $4, $5, $6, $7)
                    ON CONFLICT ("id") DO UPDATE SET
                      "kind" = EXCLUDED."kind",
                      "url" = EXCLUDED."url",
                      "title" = EXCLUDED."title",
                      "license" = EXCLUDED."license",
                      "content_hash" = EXCLUDED."content_hash"
                    "#,
                )
                .bind(sid)
                .bind(&place_id)
                .bind(kind)
                .bind(url)
                .bind(title)
                .bind(license)
                .bind(content_hash)
                .execute(pool)
                .await?;
                sources_upserted += 1;
            }
        }

        if let Some(facts) = d["facts"].as_array() {
            for (idx, fact) in facts.iter().enumerate() {
                let fid = fact["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("fact-{short_pid}-{}", idx + 1));
                let key = fact["key"].as_str().unwrap_or_default().to_string();
                if key.is_empty() {
                    continue;
                }
                let value_json = if !fact["value"].is_null() {
                    fact["value"].clone()
                } else {
                    fact["valueJson"].clone()
                };
                let source_id = fact["sourceId"].as_str().map(str::to_string);
                let confidence = fact["confidence"].as_f64();
                sqlx::query(
                    r#"
                    INSERT INTO "place_facts" ("id", "place_id", "key", "value_json", "source_id", "confidence", "verified_at")
                    VALUES ($1, $2, $3, $4, $5, $6, now())
                    ON CONFLICT ("id") DO UPDATE SET
                      "key" = EXCLUDED."key",
                      "value_json" = EXCLUDED."value_json",
                      "source_id" = EXCLUDED."source_id",
                      "confidence" = EXCLUDED."confidence",
                      "verified_at" = now()
                    "#,
                )
                .bind(fid)
                .bind(&place_id)
                .bind(key)
                .bind(value_json)
                .bind(source_id)
                .bind(confidence)
                .execute(pool)
                .await?;
                facts_upserted += 1;
            }
        }

        if let Some(events) = d["events"].as_array() {
            for (idx, evt) in events.iter().enumerate() {
                let eid = evt["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("hist-{short_pid}-{}", idx + 1));
                let date_text = evt["dateText"].as_str().unwrap_or("").to_string();
                let title = evt["title"].as_str().unwrap_or("").to_string();
                let description = evt["description"].as_str().unwrap_or("").to_string();
                if title.is_empty() {
                    continue;
                }
                let source_id = evt["sourceId"].as_str().map(str::to_string);
                let order_index = evt["orderIndex"].as_i64().unwrap_or((idx + 1) as i64) as i32;
                sqlx::query(
                    r#"
                    INSERT INTO "place_history_events" ("id", "place_id", "date_text", "title", "description", "source_id", "order_index")
                    VALUES ($1, $2, $3, $4, $5, $6, $7)
                    ON CONFLICT ("id") DO UPDATE SET
                      "date_text" = EXCLUDED."date_text",
                      "title" = EXCLUDED."title",
                      "description" = EXCLUDED."description",
                      "source_id" = EXCLUDED."source_id",
                      "order_index" = EXCLUDED."order_index"
                    "#,
                )
                .bind(eid)
                .bind(&place_id)
                .bind(date_text)
                .bind(title)
                .bind(description)
                .bind(source_id)
                .bind(order_index)
                .execute(pool)
                .await?;
                events_upserted += 1;
            }
        }

        if let Some(media) = d["mediaLinks"].as_array() {
            for (idx, m) in media.iter().enumerate() {
                let mid = m["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("media-{short_pid}-{}", idx + 1));
                let platform = m["platform"].as_str().unwrap_or("youtube").to_string();
                let url = m["url"].as_str().unwrap_or("").to_string();
                let title = m["title"].as_str().unwrap_or("").to_string();
                if url.is_empty() || title.is_empty() {
                    continue;
                }
                sqlx::query(
                    r#"
                    INSERT INTO "place_media_links" ("id", "place_id", "platform", "url", "title", "status")
                    VALUES ($1, $2, $3, $4, $5, 'approved')
                    ON CONFLICT ("id") DO UPDATE SET
                      "platform" = EXCLUDED."platform",
                      "url" = EXCLUDED."url",
                      "title" = EXCLUDED."title"
                    "#,
                )
                .bind(mid)
                .bind(&place_id)
                .bind(platform)
                .bind(url)
                .bind(title)
                .execute(pool)
                .await?;
            }
        }

        if d["reviewDigest"].is_object() {
            let rd = &d["reviewDigest"];
            let pros = if rd["pros"].is_array() {
                rd["pros"].clone()
            } else {
                Value::Array(vec![])
            };
            let cons = if rd["cons"].is_array() {
                rd["cons"].clone()
            } else {
                Value::Array(vec![])
            };
            let tips = if rd["tips"].is_array() {
                rd["tips"].clone()
            } else {
                Value::Array(vec![])
            };
            let source_ids = if rd["sourceIds"].is_array() {
                rd["sourceIds"].clone()
            } else {
                Value::Array(vec![])
            };
            sqlx::query(
                r#"
                INSERT INTO "place_review_digest" ("place_id", "pros", "cons", "tips", "source_ids", "model_id", "run_id")
                VALUES ($1, $2, $3, $4, $5, 'system-curated-v1', 'seed-run-001')
                ON CONFLICT ("place_id") DO UPDATE SET
                  "pros" = EXCLUDED."pros",
                  "cons" = EXCLUDED."cons",
                  "tips" = EXCLUDED."tips",
                  "source_ids" = EXCLUDED."source_ids"
                "#,
            )
            .bind(&place_id)
            .bind(pros)
            .bind(cons)
            .bind(tips)
            .bind(source_ids)
            .execute(pool)
            .await?;
        }

        if d["content"].is_object() {
            let c = &d["content"];
            let status = c["status"].as_str().unwrap_or("published").to_string();
            let version = c["version"].as_i64().unwrap_or(1) as i32;
            let body_mdx = c["bodyMdx"].as_str().unwrap_or("").to_string();
            let summary = c["summary"].as_str().map(str::to_string);
            let hero_image_url = c["heroImageUrl"].as_str().map(str::to_string);
            sqlx::query(
                r#"
                INSERT INTO "place_content" ("place_id", "status", "version", "body_mdx", "summary", "hero_image_url", "run_id", "published_at")
                VALUES ($1, $2, $3, $4, $5, $6, 'seed-run-001', now())
                ON CONFLICT ("place_id") DO UPDATE SET
                  "status" = EXCLUDED."status",
                  "version" = EXCLUDED."version",
                  "body_mdx" = EXCLUDED."body_mdx",
                  "summary" = EXCLUDED."summary",
                  "hero_image_url" = EXCLUDED."hero_image_url",
                  "updated_at" = now()
                "#,
            )
            .bind(&place_id)
            .bind(status)
            .bind(version)
            .bind(body_mdx)
            .bind(summary)
            .bind(hero_image_url)
            .execute(pool)
            .await?;
            contents_upserted += 1;
        }
    }

    Ok(SeedSummary {
        regions_upserted,
        places_upserted,
        tags_upserted,
        contents_upserted,
        facts_upserted,
        events_upserted,
        sources_upserted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_embedded_seed_dataset_counts() {
        let seed = load_embedded_seed().expect("valid embedded seed-data.json");
        assert_eq!(seed.regions.len(), 21);
        assert_eq!(seed.places.len(), 462);
        assert_eq!(seed.tags.len(), 23);
        let details = load_embedded_details().expect("valid embedded seed-details.json");
        assert!(details.len() >= 420);
    }

    #[test]
    fn embeds_all_28_migrations() {
        assert_eq!(crate::migrations::MIGRATIONS.len(), 28);
    }
}
