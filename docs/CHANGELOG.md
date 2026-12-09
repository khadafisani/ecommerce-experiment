# Tosca Market changelog

A record of the marketplace’s search, model, API, and product changes. Entries use Git commit dates.

## 0.3.0 (in development)

- Replaced E5 with text-only EmbeddingGemma 2 Q4_K_M. The Rust backend runs inference through llama.cpp and Vulkan and uses 512-dimensional MRL vectors for search and recommendations.
- Added a background migration for listing, canonical product, and keyword vectors, with a separate Gemma vector field in Qdrant.
- Switched the local Rust extractor to the GLiNER 2.5 INT8 OpenVINO encoder and kept the existing DanKau boundary head on CPU. Existing keyword extraction results are reused.
- Updated the API and bundled OpenAPI specification to `0.3.0`.

For local setup and upgrade steps, see [Models and GPU setup](PROJECT.md#models-and-gpu-setup).

## 0.2.0

- Added a project changelog.
- Bumped the app version from `0.1.0` to `0.2.0`.

## Project history

### December 5, 2026 — Architecture diagram

- Changed the Mermaid chart to a top-to-bottom layout so the desktop preview controls leave Qdrant visible.

**Related files.** `docs/PROJECT.md`

[View commit `7862e30`](https://github.com/khadafisani/ecommerce-experiment/commit/7862e30)

### December 4, 2026 — Optional Swagger UI

- Added the `SWAGGER_ENABLED` flag to opt in to API documentation.
- Added Swagger UI at `/api/docs/` and the bundled OpenAPI spec at `/api/openapi.json`.

**Related files.** `backend/src/swagger.rs` · `backend/openapi.json`

[View commit `140e2f5`](https://github.com/khadafisani/ecommerce-experiment/commit/140e2f5)

### December 4, 2026 — Autocomplete moves to Meilisearch

- Moved keyword, alias, and shop autocomplete from Redis to Meilisearch to reduce memory use.
- Prioritized prefix matches for keyword and shop suggestions.
- Added an E5 fallback for eligible multiword queries when lexical keyword matching finds nothing and semantic search is enabled.
- Replaced the Redis dependency with Moka `0.12.16` for in-process caching.

**Related files.** `backend/src/search.rs` · `backend/src/search/keywords.rs` · migration 0022

[View commit `062fb7a`](https://github.com/khadafisani/ecommerce-experiment/commit/062fb7a)

> **Upgrade from Redis.** Set `MEILI_URL` and provide `MEILI_KEY` when authentication is enabled.

### December 1, 2026 — GLiNER runs in process

- Moved Windows x64 GLiNER inference into the Rust API using ONNX Runtime and OpenVINO on Intel Arc.
- Added `setup-gliner.ps1` to install the pinned model and runtime.
- Kept the separate extraction worker available through `SEARCH_GLINER_MODE=http`.

**Related files.** `backend/setup-gliner.ps1` · `backend/src/search/gliner.rs` · `backend/src/search/extractor.rs`

[View commit `81e9a57`](https://github.com/khadafisani/ecommerce-experiment/commit/81e9a57)

### December 1, 2026 — Category shortcuts and recommendations

- Added an admin editor for storefront category shortcuts.
- Changed similar-product recommendations to use the viewed listing as the source.
- Limited catalog fallback to the viewed listing’s category when available.

**Related files.** `backend/src/category_shortcuts.rs` · `frontend/src/CategoryShortcutsEditor.svelte` · `backend/src/recommendations.rs`

[View commit `44eb9d1`](https://github.com/khadafisani/ecommerce-experiment/commit/44eb9d1) · [View commit `735283e`](https://github.com/khadafisani/ecommerce-experiment/commit/735283e)

### November 30, 2026 — Taxonomy and storage

- Added pagination to taxonomy browsing.
- Added Zstandard compression for new product and canonical embeddings in MariaDB.
- Kept existing JSON embeddings readable during the transition.

**Related files.** `frontend/src/TaxonomyBrowser.svelte` · `backend/src/embeddings/storage.rs` · migrations 0019–0020

[View commit `7f4088f`](https://github.com/khadafisani/ecommerce-experiment/commit/7f4088f)

### November 30, 2026 — Dependency and toolchain updates

- Updated Rust from `1.100.0` to `1.100.1`.
- Updated Bun from `1.4.4` to `1.4.5`.
- Updated Svelte from `5.58.0` to `5.59.2`.
- Updated the Vite version range from `^8.3.8` to `^8.4.0`.
- Updated the Svelte Vite plugin version range from `^7.3.1` to `^7.3.2`.
- Updated the `reqwest` dependency from `0.12` to `0.13.5`.

**Related files.** `backend/rust-toolchain.toml` · `backend/Cargo.toml` · `frontend/package.json`

[View commit `883607a`](https://github.com/khadafisani/ecommerce-experiment/commit/883607a3bd4df52f84205636fce38ac205353ab9)

### November 29, 2026 — Search service migration

- Moved submitted search and listing recommendations to Qdrant.
- Moved autocomplete to Redis in this iteration.
- Added a MariaDB migration to queue existing records for indexing.

**Related files.** `backend/src/search/qdrant_index.rs` · `backend/src/search/redis_index.rs` · migration 0017

[View commit `dab573a`](https://github.com/khadafisani/ecommerce-experiment/commit/dab573a)

### November 28, 2026 — Canonical hybrid search

- Grouped equivalent listings from different merchants under a canonical product.
- Added hybrid search for canonical products.
- Added typo-aware keyword autocomplete.

**Related files.** `backend/src/search/canonical.rs` · `backend/src/search/keywords.rs` · migration 0014

[View commit `02f8e35`](https://github.com/khadafisani/ecommerce-experiment/commit/02f8e35)

### November 25, 2026 — Backend configuration

- Added `DATABASE_POOL_MAX_CONNECTIONS` to configure the MariaDB pool limit.
- Added `EMBEDDINGS_DEVICE=directml` to enable Windows GPU embeddings.

**Related files.** `backend/.env.example` · `backend/src/embeddings.rs`

[View commit `a084ba8`](https://github.com/khadafisani/ecommerce-experiment/commit/a084ba8)

### November 21, 2026 — Recommendations and record history

- Added embedding-based product recommendations.
- Added trending products to Explore.
- Added record history endpoints for merchant and admin operations.

**Related files.** `backend/src/recommendations.rs` · `backend/src/operations/history.rs` · migrations 0008–0009

[View commit `6aa4524`](https://github.com/khadafisani/ecommerce-experiment/commit/6aa4524) · [View commit `41d5242`](https://github.com/khadafisani/ecommerce-experiment/commit/41d5242)

### November 21, 2026 — Checkout and account hardening

- Hardened browser session and credential handling.
- Added upload size limits.
- Resized product images before upload.
- Released stock when unpaid reservations expired.

**Related files.** `backend/src/auth.rs` · `backend/src/commerce.rs` · `backend/src/uploads.rs` · `frontend/src/upload-media.ts`

[View commit `36b9c54`](https://github.com/khadafisani/ecommerce-experiment/commit/36b9c54)

### November 20, 2026 — Initial marketplace

- Added the storefront, merchant workspace, and admin workspace.
- Added guest checkout.
- Added catalog search backed by a MariaDB outbox.

**Related files.** `backend/Cargo.toml` · `frontend/src/App.svelte` · migrations 0001–0002 and 0006

[View commit `3dfd3f8`](https://github.com/khadafisani/ecommerce-experiment/commit/3dfd3f8)

## Versioning

The app version lives in [`backend/Cargo.toml`](../backend/Cargo.toml). With each release, update the package version in Cargo, refresh `backend/Cargo.lock`, and sync `info.version` in [`backend/openapi.json`](../backend/openapi.json). Record user-visible changes and any upgrade steps here as they land. While the app is in `0.x`, use a patch bump for fixes and a minor bump for features or breaking changes. When cutting a release, date the changelog entry and link it to the matching `vMAJOR.MINOR.PATCH` Git tag.
