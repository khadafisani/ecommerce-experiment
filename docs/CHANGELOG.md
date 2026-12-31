# Tosca Market changelog

A record of the marketplace’s search, model, API, and product changes. Entries use Git commit dates.

## 0.3.2

- Replaced Granite with Harrier OSS v1 270M Q8_0 (640-dimensional last-token embeddings) through Rust llama.cpp with full Vulkan offload. Harrier vectors migrate in the background and old Qdrant vectors remain until verified cleanup.
- Changed Qdrant listing and canonical vectors to Turbo16 with pinned TurboQuant 2-bit rescoring, cold HNSW storage, and inline storage disabled.

## 0.3.1

### Dependency upgrades

- `svelte` 5.60.2
- `vite` 8.4.2
- `@sveltejs/vite-plugin-svelte` 7.3.3
- `@lucide/svelte` 1.89.0
- `svelte-check` 4.7.9
- `serde` 1.0.230
- `serde_json` 1.0.157
- `lettre` 0.11.26
- `libloading` 0.9.1

### Other changes

- Made minor documentation updates.
- Updated Meilisearch to `1.60.2`.
- Updated the API and bundled OpenAPI specification to `0.3.1`.

## 0.3.0

- Replaced E5 with text-only EmbeddingGemma 2 Q4_K_M. The Rust backend runs inference through llama.cpp and Vulkan and uses 512-dimensional MRL vectors for search and recommendations.
- Added a background migration for listing, canonical product, and keyword vectors, with a separate Gemma vector field in Qdrant.
- Switched the local Rust extractor to the GLiNER 2.5 INT8 OpenVINO encoder and kept the existing DanKau boundary head on CPU. Existing keyword extraction results are reused.
- Updated the API and bundled OpenAPI specification to `0.3.0`.

For local setup and upgrade steps, see [Models and GPU setup](PROJECT.md#models-and-gpu-setup).

## 0.2.0

- Added a project changelog.
- Bumped the app version from `0.1.0` to `0.2.0`.

## Project history

### December 10, 2026 — Dependency upgrades and documentation updates

- Updated the frontend to Svelte `5.60.2` and Vite `8.4.2`, and refreshed the Svelte Vite plugin, `svelte-check`, and Lucide icons.
- Updated Serde, `serde_json`, and `lettre`. Upgraded `libloading` to `0.9.1` and adapted the Windows DLL binding to its new API.
- Added the GitHub mark and a light and dark theme switch to the docs header. Dark mode is the default, and the site remembers the reader’s choice.
- Updated the technology stack and environment variable documentation, added service logos to the architecture diagram, and updated the local setup guide to Meilisearch `1.60.2`.

[View commits `475dcca`–`1ec1d6f`](https://github.com/khadafisani/ecommerce-experiment/compare/7a03e7fb0e73faa58e6061ea2d2eb671aaeba849..1ec1d6ff11a8c3db8a5c3b41a4caa94ba2d5ef54)

### December 9, 2026 — EmbeddingGemma migration and GLiNER INT8

- Replaced E5 with EmbeddingGemma 2 Q4_K_M. The Rust backend runs it through llama.cpp and Vulkan and uses 512-dimensional vectors for search and recommendations.
- Added a background migration for listing, canonical product, and keyword embeddings, and a separate named vector in Qdrant for Gemma.
- Switched the local GLiNER 2.5 extractor to an INT8 OpenVINO encoder and kept the existing DanKau boundary head on CPU. Existing extraction results are reused.
- Updated the Windows model setup and bumped the API and bundled OpenAPI specification to `0.3.0`.

[View commit `7a03e7f`](https://github.com/khadafisani/ecommerce-experiment/commit/7a03e7fb0e73faa58e6061ea2d2eb671aaeba849)

### December 5, 2026 — Architecture diagram

- Changed the Mermaid chart to a top-to-bottom layout so the desktop preview controls leave Qdrant visible.

[View commit `7862e30`](https://github.com/khadafisani/ecommerce-experiment/commit/7862e30)

### December 4, 2026 — Swagger UI and Meilisearch autocomplete

- Added the `SWAGGER_ENABLED` flag to opt in to API documentation.
- Added Swagger UI at `/api/docs/` and the bundled OpenAPI spec at `/api/openapi.json`.
- Moved keyword, alias, and shop autocomplete from Redis to Meilisearch to reduce memory use.
- Prioritized prefix matches for keyword and shop suggestions.
- Added an E5 fallback for eligible multiword queries when lexical keyword matching finds nothing and semantic search is enabled.
- Replaced the Redis dependency with Moka `0.12.16` for in-process caching.

> **Upgrade from Redis.** Set `MEILI_URL` and provide `MEILI_KEY` when authentication is enabled.

[View commits `062fb7a`–`140e2f5`](https://github.com/khadafisani/ecommerce-experiment/compare/44eb9d109bf9667986ec98fa958cf3e048549b60..140e2f5950bd00983b43b44c37073c5af42f6bda)

### December 1, 2026 — In-process GLiNER, category shortcuts, and recommendations

- Moved Windows x64 GLiNER inference into the Rust API using ONNX Runtime and OpenVINO on Intel Arc.
- Added `setup-gliner.ps1` to install the pinned model and runtime.
- Kept the separate extraction worker available through `SEARCH_GLINER_MODE=http`.
- Added an admin editor for storefront category shortcuts.
- Changed similar-product recommendations to use the viewed listing as the source.
- Limited catalog fallback to the viewed listing’s category when available.

[View commits `81e9a57`–`44eb9d1`](https://github.com/khadafisani/ecommerce-experiment/compare/59283afcacdcb59d71fdb0f92a1b13540c4a5932..44eb9d109bf9667986ec98fa958cf3e048549b60)

### November 30, 2026 — Taxonomy, storage, and dependency updates

- Added pagination to taxonomy browsing.
- Added Zstandard compression for new product and canonical embeddings in MariaDB.
- Kept existing JSON embeddings readable during the transition.
- Updated Rust from `1.100.0` to `1.100.1`.
- Updated Bun from `1.4.4` to `1.4.5`.
- Updated Svelte from `5.58.0` to `5.59.2`.
- Updated the Vite version range from `^8.3.8` to `^8.4.0`.
- Updated the Svelte Vite plugin version range from `^7.3.1` to `^7.3.2`.
- Updated the `reqwest` dependency from `0.12` to `0.13.5`.

[View commits `7f4088f`–`883607a`](https://github.com/khadafisani/ecommerce-experiment/compare/dab573ac5c184ab8e5a523cb3d5adf3700b9eae8..883607a3bd4df52f84205636fce38ac205353ab9)

### November 29, 2026 — Search service migration

- Moved submitted search and listing recommendations to Qdrant.
- Moved autocomplete to Redis in this iteration.
- Added a MariaDB migration to queue existing records for indexing.

[View commit `dab573a`](https://github.com/khadafisani/ecommerce-experiment/commit/dab573a)

### November 28, 2026 — Canonical hybrid search

- Grouped equivalent listings from different merchants under a canonical product.
- Added hybrid search for canonical products.
- Added typo-aware keyword autocomplete.

[View commit `02f8e35`](https://github.com/khadafisani/ecommerce-experiment/commit/02f8e35)

### November 25, 2026 — Backend configuration

- Added `DATABASE_POOL_MAX_CONNECTIONS` to configure the MariaDB pool limit.
- Added `EMBEDDINGS_DEVICE=directml` to enable Windows GPU embeddings.

[View commit `a084ba8`](https://github.com/khadafisani/ecommerce-experiment/commit/a084ba8)

### November 21, 2026 — Recommendations, record history, and checkout hardening

- Added embedding-based product recommendations.
- Added trending products to Explore.
- Added record history endpoints for merchant and admin operations.
- Hardened browser session and credential handling.
- Added upload size limits.
- Resized product images before upload.
- Released stock when unpaid reservations expired.

[View commits `6aa4524`–`36b9c54`](https://github.com/khadafisani/ecommerce-experiment/compare/d52edc7c8acf633f78242fa4fe25366238ded0d5..36b9c54af286a074cdbf3c6fcda2b4f35e89071f)

### November 20, 2026 — Initial marketplace

- Added the storefront, merchant workspace, and admin workspace.
- Added guest checkout.
- Added catalog search backed by a MariaDB outbox.

[View commit `3dfd3f8`](https://github.com/khadafisani/ecommerce-experiment/commit/3dfd3f8)

## Versioning

The app version lives in [`backend/Cargo.toml`](../backend/Cargo.toml). With each release, update the package version in Cargo, refresh `backend/Cargo.lock`, and sync `info.version` in [`backend/openapi.json`](../backend/openapi.json). Record user-visible changes and any upgrade steps here as they land. While the app is in `0.x`, use a patch bump for fixes and a minor bump for features or breaking changes. When cutting a release, date the changelog entry and link it to the matching `vMAJOR.MINOR.PATCH` Git tag.
