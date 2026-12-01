use std::collections::HashSet;

use axum::{extract::State, routing::get};
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, types::Json as SqlJson};

use crate::{
    App, CACHE_CONTROL, Error, IntoResponse, Json, MySql, Response, Result, Router, auth::User,
    json, ok,
};

const SHORTCUTS_KEY: &str = "storefront:category-shortcuts";
const POPULARITY_KEY: &str = "storefront:category-popularity";
const MAX_SHORTCUTS: usize = 12;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Icon {
    Headphones,
    Shirt,
    House,
    Sparkles,
    Volleyball,
    Laptop,
    Smartphone,
    Utensils,
    BookOpen,
    Package,
}

const DEFAULT_GROUPS: &[(Icon, &[&str])] = &[
    (
        Icon::Headphones,
        &[
            "Electronics",
            "Computers & Tablets",
            "Cell Phones & Accessories",
        ],
    ),
    (
        Icon::Shirt,
        &["Fashion", "Women's Clothing", "Men's Clothing"],
    ),
    (
        Icon::House,
        &["Home & Living", "Kitchen & Dining", "Home Décor Products"],
    ),
    (Icon::Sparkles, &["Beauty", "Beauty & Personal Care"]),
    (
        Icon::Volleyball,
        &["Sports", "Sports & Fitness", "Sports & Outdoors"],
    ),
];

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Choice {
    category_id: i64,
    icon: Icon,
}

#[derive(Deserialize, Serialize)]
struct Shortcut {
    #[serde(flatten)]
    choice: Choice,
    name: String,
}

#[derive(Deserialize)]
struct Settings {
    items: Vec<Choice>,
}

#[derive(Deserialize, Serialize, sqlx::FromRow)]
struct Popularity {
    id: i64,
    name: String,
    units: i64,
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/category-shortcuts", get(public_shortcuts))
        .route(
            "/admin/category-shortcuts",
            get(admin_shortcuts).put(save_shortcuts),
        )
}

async fn load_shortcuts(app: &App) -> Result<Vec<Shortcut>> {
    let settings: Option<SqlJson<Vec<Choice>>> =
        sqlx::query_scalar("SELECT shortcuts FROM storefront_category_settings WHERE id=1")
            .fetch_one(&app.db)
            .await?;
    let mut query = QueryBuilder::<MySql>::new(
        "SELECT id,name FROM taxonomy WHERE kind='category' AND status='approved'",
    );
    if let Some(SqlJson(choices)) = settings {
        if choices.is_empty() {
            return Ok(Vec::new());
        }
        query.push(" AND id IN (");
        let mut ids = query.separated(",");
        for choice in &choices {
            ids.push_bind(choice.category_id);
        }
        ids.push_unseparated(")");
        let terms: Vec<(i64, String)> = query.build_query_as().fetch_all(&app.db).await?;
        return Ok(choices
            .into_iter()
            .filter_map(|choice| {
                let (_, name) = terms.iter().find(|(id, _)| *id == choice.category_id)?;
                Some(Shortcut {
                    choice,
                    name: name.clone(),
                })
            })
            .collect());
    }

    query.push(" AND name IN (");
    let mut names = query.separated(",");
    for name in DEFAULT_GROUPS.iter().flat_map(|(_, names)| names.iter()) {
        names.push_bind(*name);
    }
    names.push_unseparated(")");
    let terms: Vec<(i64, String)> = query.build_query_as().fetch_all(&app.db).await?;
    Ok(DEFAULT_GROUPS
        .iter()
        .filter_map(|(icon, names)| {
            let (id, name) = names
                .iter()
                .find_map(|name| terms.iter().find(|(_, term)| term == name))?;
            Some(Shortcut {
                choice: Choice {
                    category_id: *id,
                    icon: *icon,
                },
                name: name.clone(),
            })
        })
        .collect())
}

async fn public_shortcuts(State(app): State<App>) -> Result<Response> {
    let items: Vec<Shortcut> = match app.search.cached(SHORTCUTS_KEY).await {
        Some(items) => items,
        None => {
            let items = load_shortcuts(&app).await?;
            app.search.cache(SHORTCUTS_KEY, &items).await;
            items
        }
    };
    Ok((
        [(CACHE_CONTROL, "public, max-age=60")],
        Json(json!({"items":items})),
    )
        .into_response())
}

async fn admin_shortcuts(State(app): State<App>, user: User) -> Result {
    user.admin()?;
    let items = load_shortcuts(&app).await?;
    let popularity: Vec<Popularity> = match app.search.cached(POPULARITY_KEY).await {
        Some(items) => items,
        None => {
            let items = sqlx::query_as(
                "SELECT t.id,t.name,CAST(SUM(l.quantity) AS SIGNED) AS units
                 FROM checkouts c JOIN orders o ON o.checkout_id=c.id
                 JOIN order_lines l ON l.order_id=o.id JOIN products p ON p.id=l.product_id
                 JOIN taxonomy t ON t.id=p.category_id
                 WHERE c.payment='paid' AND c.created_at>=UTC_TIMESTAMP()-INTERVAL 30 DAY
                   AND o.status NOT IN ('cancelled','rejected','return_completed')
                   AND t.kind='category' AND t.status='approved'
                 GROUP BY t.id,t.name ORDER BY units DESC,t.name LIMIT 20",
            )
            .fetch_all(&app.db)
            .await?;
            app.search.cache(POPULARITY_KEY, &items).await;
            items
        }
    };
    Ok(Json(json!({"items":items,"popularity":popularity})))
}

async fn save_shortcuts(State(app): State<App>, user: User, Json(input): Json<Settings>) -> Result {
    user.admin()?;
    let mut ids = HashSet::new();
    if input.items.len() > MAX_SHORTCUTS
        || input
            .items
            .iter()
            .any(|item| item.category_id <= 0 || !ids.insert(item.category_id))
    {
        return Err(Error::bad("Choose up to 12 different approved categories"));
    }

    if !ids.is_empty() {
        let mut query = QueryBuilder::<MySql>::new(
            "SELECT COUNT(*) FROM taxonomy WHERE kind='category' AND status='approved' AND id IN (",
        );
        let mut binds = query.separated(",");
        for id in &ids {
            binds.push_bind(id);
        }
        binds.push_unseparated(")");
        let count: i64 = query.build_query_scalar().fetch_one(&app.db).await?;
        if usize::try_from(count) != Ok(ids.len()) {
            return Err(Error::bad("Choose approved categories"));
        }
    }
    sqlx::query("UPDATE storefront_category_settings SET shortcuts=? WHERE id=1")
        .bind(SqlJson(input.items))
        .execute(&app.db)
        .await?;
    app.search.invalidate_cache(SHORTCUTS_KEY).await;
    Ok(ok())
}
