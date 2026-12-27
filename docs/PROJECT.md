# Tosca Market project documentation

Tosca Market is an Indonesian marketplace experiment. It follows a purchase from discovery and checkout through merchant fulfillment and admin moderation, while exploring how search, recommendations, and request handling affect the shopping experience. For installation, see the [README](../README.md).

For recent changes and version history, see the [changelog](CHANGELOG.md).

## Technology stack

| Technology             | Reason / Description                                                                                                                                                                                                                                                                                                                   |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Rust and Axum**      | Rust provides memory safety without a garbage collector. Axum handles HTTP requests for the storefront and workspaces, while asynchronous I/O lets the backend serve other requests while waiting on MariaDB or a search service. The same backend runs search indexing workers and expires unpaid checkouts.                          |
| **Svelte 5.60.2**      | Builds the storefront, merchant workspace, and admin workspace. Svelte compiles components into targeted DOM updates, so interactions such as typing in search or changing a cart quantity update the affected UI. Vite provides the development server and production build, and Bun installs frontend dependencies and runs scripts. |
| **MariaDB**            | Stores the authoritative catalog, stock, accounts, and orders. Transactions keep related checkout and stock changes consistent. Catalog changes record indexing work in the same transaction, so workers can retry updates to the search indexes after a failure.                                                                      |
| **Qdrant**             | Searches shops and products after a shopper submits a query and ranks related listings for recommendations. With semantic search enabled, vector similarity can surface products even when their wording differs. MariaDB verifies live listing availability and pricing for recommendations.                                          |
| **Meilisearch 1.60.2** | Suggests keywords, aliases, and shop names as shoppers type. Prefix matching can complete partial words, and typo tolerance keeps suggestions useful when shoppers mistype. Ranking rules prioritize signals such as matched words, typos, and exactness.                                                                              |
| **Moka**               | Caches recommendation IDs and category shortcuts in each backend process. Cache hits let repeat requests reuse those values without another service call for the cached data. Entries expire after 60 seconds, and each process has an 8 MiB serialized-entry budget.                                                                  |

[Qdrant recommendation queries](https://qdrant.tech/documentation/search/explore/#recommendation-api) · [Meilisearch bucket-sort ranking](https://www.meilisearch.com/blog/bucket-sort-guide)

## What the marketplace does

| Workspace           | Main features                                                                                                                                                                                                                                  |
| ------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Storefront**      | Browse and search listings, get keyword and shop suggestions, discover products in Explore, add products to a cart, and check out as a guest or signed-in customer. Customers can follow their orders, submit reviews, and request returns.    |
| **Merchant**        | Manage listings, variants, stock, fulfillment, employee access, and sales dashboards. Merchants enter shipping and tracking details manually and can reply to reviews.                                                                         |
| **Admin**           | Manage users, shops, couriers, and category shortcuts. Approve taxonomy and listings, moderate reviews, and confirm manual payments.                                                                                                           |
| **Recommendations** | Rank listings using recent views, cart activity, orders, and items bought together. Explore blends personalized results with trending and newer products. MariaDB checks live availability and pricing before the API returns recommendations. |

Manual checkout reserves stock for 24 hours by default. The backend cancels expired unpaid checkouts and releases their stock. Shipping is calculated per shop, and the tax rate is configurable. Payment gateway integration and live courier tracking are future work.

## How the system fits together

```mermaid
flowchart TB
    Browser["Svelte storefront and workspaces"] --> API["Rust and Axum API"]
    API -->|Orders, catalog, and live availability| DB[("MariaDB")]
    API -->|Autocomplete while typing| Meili[("Meilisearch")]
    API -->|Submitted search and recommendations| Qdrant[("Qdrant")]
    API -.->|Query embedding when enabled| Models
    DB -->|Durable outbox| Worker["Background workers"]
    Models["GLiNER 2.5 INT8 and Granite Embedding 97M R2 (in-process)"] -->|Extracted text and embeddings| Worker
    Worker -->|Keyword phrases, aliases, and shop names| Meili
    Worker -->|Listing, shop, and canonical projections| Qdrant
```

![Rust](assets/system-flow/rust.svg) ![Axum](assets/system-flow/axum.svg) ![MariaDB](assets/system-flow/mariadb.svg) ![Meilisearch](assets/system-flow/meilisearch.svg) ![Qdrant](assets/system-flow/qdrant.svg)

- **While typing**, Meilisearch suggests short keyword phrases, aliases, and shop names. Prefix and typo-tolerant matches come first. With semantic search enabled, a multiword query can fall back to Granite Embedding 97M R2 similarity when lexical keyword matching finds nothing.
- **On Enter**, Qdrant searches shops and tries canonical product groups first for products. A canonical group represents a product that may be sold by several merchants. MariaDB checks which listings in the group are visible and whether their variants match the query. When that path yields no eligible product results, the backend searches the Qdrant listing index directly.
- **When the catalog changes**, MariaDB queues work in the same transaction as the change. Background workers refresh the secondary indexes and acknowledge outbox work after the destination confirms the write. Indexes can be rebuilt from the catalog and stored embeddings. [Search routing and outbox worker](../backend/src/search.rs)

## Models and GPU setup

| Task                           | Model                                                                            | How it is used                                                                                                                                                                                                                                                                                                                                                                                                            |
| ------------------------------ | -------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Vector embeddings              | [Granite Embedding 97M Multilingual R2](https://huggingface.co/ibm-granite/granite-embedding-97m-multilingual-r2) | Uses the Q8_0 GGUF (ModernBERT, 12 layers, CLS pooling) with 384-dimensional L2-normalized vectors for recommendations, canonical search, and keyword fallback. It runs through llama.cpp with all layers on Vulkan.                                                                                                                                    |
| Named entity recognition (NER) | [Fastino GLiNER 2.5 multi-v1](https://huggingface.co/fastino/gliner2.5-multi-v1) | Helps extract product names and attributes from catalog text and submitted queries. The backend validates the extracted text and groups listings by the normalized product name, brand, and category. The Windows local path uses a pinned [INT8 OpenVINO encoder](https://huggingface.co/alanfzc/gliner2.5-multi-v1-int8-ov) and the [DanKau ONNX boundary head](https://huggingface.co/DanKau/gliner2.5-multi-v1-onnx). |

In the Windows x64 local setup, one `cargo run --release --locked` starts Axum and its background workers. Both models run inside the Axum process. Granite uses the pinned llama.cpp DLLs with full Vulkan offload. GLiNER uses OpenVINO on Intel Arc for its INT8 encoder and ONNX Runtime on the CPU for the boundary head. [Embedding runtime](../backend/src/embeddings.rs) · [GLiNER runtime](../backend/src/search/gliner.rs)

### Set up both models on Windows

Extract the pinned Prism build `prism-b12232-f702476` for Windows x64 and Vulkan. From `backend/` in PowerShell, pass its directory to the embedding setup script. Both scripts verify the model downloads. [Prism release](https://github.com/PrismML-Eng/llama.cpp/releases/tag/prism-b12232-f702476)

```powershell
.\setup-gliner.ps1
.\setup-embeddings.ps1 -LlamaDir 'C:/llama-prism-b12232-f702476-bin-win-vulkan-x64'
```

Set `GRANITE_LLAMA_DIR` in `backend/.env` to that same directory. Keep `EMBEDDINGS_DEVICE=vulkan` for GPU inference and set `SEARCH_GLINER_MODE=local` to select the in-process extractor. Enable `SEMANTIC_SEARCH_ENABLED=true` for semantic search and `RECOMMENDATIONS_ENABLED=true` for personalized recommendations. Run the backend from the same directory.

```powershell
cargo run --release --locked
```

The embedding worker loads Granite during startup when either feature is enabled and logs `local text embedder ready`. GLiNER loads on its first extraction job and logs `INT8 GLiNER encoder and CPU boundary ready`.

### Upgrade an existing E5 catalog

Start the backend with `EMBEDDINGS_DEVICE=vulkan`. To move an existing catalog to Granite, run `cargo run --release --locked -- --migrate-granite` from `backend/`. It requeues listing, canonical, and keyword rows for the `granite_embedding_97m_r2_384_v1` model and removes the previous E5 and EmbeddingGemma named vectors from both Qdrant listing and canonical collections. The running backend worker then fills Granite vectors in the background at roughly 200+ products per second, and a later `--backfill-embeddings` pass can republish compressed listing vectors from MariaDB.

The workers generate Gemma embeddings for new listings and queue active E5 listings in batches after processing the listing jobs that are already due. With semantic search enabled, the workers also migrate canonical product and keyword embeddings. Listing and canonical vectors are written to Qdrant; MariaDB retains temporary Zstandard-compressed listing and canonical vectors until the migration backfill completes, while keyword embeddings remain in MariaDB for Meilisearch.

Qdrant uses the named vector `granite_embedding_97m_r2_384_v1` for Granite queries. The listing worker promotes rows from previous models when the live queue is drained, and the canonical and keyword workers re-embed rows whose model tag differs. Meilisearch continues to serve lexical autocomplete while its Granite embedder is prepared. GLiNER keeps the existing extraction fingerprints and handles new and pending jobs as they reach the worker.

### Use a separate extraction worker

Use HTTP mode on other platforms or to run extraction separately. For example, from `backend/`, start the Python CPU worker in its own environment:

```powershell
py -3.12 -m venv .venv-gliner
.\.venv-gliner\Scripts\python.exe -m pip install -r gliner-common-requirements.txt
.\.venv-gliner\Scripts\python.exe gliner_worker.py --port 11439
```

Set `SEARCH_GLINER_MODE=http` and `SEARCH_GLINER_URL=http://127.0.0.1:11439` before starting the backend. A second HTTP endpoint can be configured as a fallback. [Python worker](../backend/gliner_worker.py)

## Backend environment variables

Copy the [example environment file](../backend/.env.example) to `backend/.env` for local development.

| Variable                                          | Default or example                                       | Purpose                                                                                                                                                           |
| ------------------------------------------------- | -------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `DATABASE_URL`                                    | `mysql://root:YOUR_PASSWORD@127.0.0.1:3306/tosca_market` | Required MariaDB URL. Remote connections require `ssl-mode=VERIFY_IDENTITY` and a trusted server certificate.                                                     |
| `DATABASE_POOL_MAX_CONNECTIONS`                   | `100`                                                    | Maximum MariaDB pool size per backend process.                                                                                                                    |
| `BIND`, `APP_URL`                                 | `127.0.0.1:8080`, `http://localhost:5173`                | Backend listen address and exact browser origin, including the port. Use HTTPS for non-loopback origins.                                                          |
| `JWT_SECRET`                                      | Required                                                 | Use a randomly generated secret of at least 32 bytes for browser sessions.                                                                                        |
| `QDRANT_GRPC_URL`, `QDRANT_API_KEY`               | `http://127.0.0.1:6334`, optional                        | Qdrant endpoint and key when authentication is enabled.                                                                                                           |
| `MEILI_URL`, `MEILI_KEY`                          | `http://127.0.0.1:7700`, optional                        | Meilisearch endpoint and key when authentication is enabled. The backend key needs search, index creation, settings, document writes and deletes, and task reads. |
| `SEARCH_NAMESPACE`                                | `tosca_market`                                           | Prefix for search indexes and collections. Use a distinct namespace per catalog and the same one for replicas of that catalog.                                    |
| `RECOMMENDATIONS_ENABLED`                         | `false`                                                  | Enables personalized recommendations and initializes Granite Embedding 97M R2 for listing embeddings.                                                                     |
| `SEMANTIC_SEARCH_ENABLED`                         | `false`                                                  | Enables semantic fallback and background Granite Embedding 97M R2 work for canonical products and autocomplete phrases.                                                   |
| `EMBEDDINGS_DEVICE`                               | `vulkan`                                                 | Granite execution device. Also accepts `cpu`.                                                                                                              |
| `GRANITE_LLAMA_DIR`, `GRANITE_MODEL_PATH`         | optional, `backend/embedding-assets/granite-q8.gguf`    | Pinned Prism Vulkan DLL directory and optional Granite Q8_0 model path.                                                                                           |
| `SEARCH_GLINER_MODE`                              | `local` on Windows x64, `http` elsewhere                 | Selects the in-process OpenVINO extractor or the separate HTTP worker.                                                                                            |
| `GLINER_ASSET_DIR`                                | `backend/gliner-assets`                                  | Optional asset directory for the local GLiNER model and runtime.                                                                                                  |
| `SEARCH_GLINER_URL`, `SEARCH_GLINER_FALLBACK_URL` | `http://127.0.0.1:11439`, optional                       | Primary and optional fallback endpoints for HTTP extraction.                                                                                                      |
| `SWAGGER_ENABLED`                                 | `false`                                                  | Enables Swagger UI and its OpenAPI JSON endpoint.                                                                                                                 |
| `ADMIN_EMAIL`, `ADMIN_PASSWORD`                   | optional                                                 | Set both to seed an administrator.                                                                                                                                |
| `SMTP_URL`, `SMTP_FROM`                           | optional                                                 | SMTP server and sender for account recovery emails.                                                                                                               |
| `TAX_BASIS_POINTS`                                | `0`                                                      | Checkout tax rate in basis points. For example, `1100` is 11%.                                                                                                    |
| `PAYMENT_HOLD_HOURS`                              | `24`                                                     | Hours before unpaid checkout stock is released, from 1 to 720.                                                                                                    |
| `MANUAL_PAYMENT_INSTRUCTIONS`                     | optional                                                 | Text shown to buyers who need to complete manual payment.                                                                                                         |
| `DEMO_CATALOG`, `ALLOW_TEST_ACCOUNTS`             | Both `false`                                             | Seeds a sample catalog at startup or enables fixture sign-in on a local test database.                                                                            |

## Qdrant configuration

The backend uses gRPC on port `6334`. Use HTTP port `6333` for the dashboard and health checks. For a local native instance, you can save a configuration file alongside the executable:

```yaml
service:
  host: 127.0.0.1
  http_port: 6333
  grpc_port: 6334

storage:
  storage_path: ./storage
```

```powershell
.\qdrant.exe --config-path .\config.yaml
```

Run this from a directory where Qdrant can persist its data. [Qdrant dashboard](http://127.0.0.1:6333/dashboard), [Qdrant configuration reference](https://qdrant.tech/documentation/ops-configuration/configuration/)

The backend creates the listing and canonical collections or adds the named vector `granite_embedding_97m_r2_384_v1` to the existing collections.

| Setting                      | Value                               | Why it matters                                                                                           |
| ---------------------------- | ----------------------------------- | -------------------------------------------------------------------------------------------------------- |
| Vector size and distance     | 384 dimensions, cosine              | Matches the Granite Embedding 97M R2 output and its similarity metric.                                   |
| Datatype                     | `turbo8`                            | Stores original vectors in an 8-bit representation on disk, about one-quarter of float32 vector storage. |
| Vector and HNSW memory tiers | `cold`                              | Disk-backed storage allows the working set to warm as queries read it.                                   |
| HNSW inline storage          | `true`                              | Keeps vector payloads with the HNSW graph for disk-backed rescoring.                                     |
| Rescoring                    | `by_shard` with `oversampling: 3.0` | Reranks quantized candidates against the original vectors.                                               |
| Quantization                 | TurboQuant `bits1`, memory `cold`   | Uses a compact 1-bit quantized representation for candidate selection.                                   |
| HNSW indexing                | algorithm `auto`, effort `medium`   | Enables PiPNN for large fresh segments with balanced build effort.                                       |

The backend applies the memory settings to its existing collections and checks that they already use the required datatype. The server YAML sets the listener and storage path. The backend source owns the collection schema. Payload indexes also contribute to RAM, and rebuilding segments can temporarily raise memory use. Inspect the dashboard’s **Memory** tab after optimization finishes when comparing steady-state usage. [Collection setup](../backend/src/search/qdrant_index.rs), [Turbo8](https://qdrant.tech/documentation/manage-data/vectors/#turbo8), [Memory tiers](https://qdrant.tech/documentation/ops-configuration/memory-tiers/), [Monitoring memory](https://qdrant.tech/documentation/ops-monitoring/memory-usage/)

## Local development options

### Sample data and workspaces

Set `DEMO_CATALOG=true` for a small sample catalog on startup. To seed the larger test marketplace, run this from `backend/` against a local database:

```powershell
cargo run --release --locked -- --seed-test
```

The fixture includes 24 shops, 768 products, 2,304 variants, 240 buyers, 48 shop employees, and 10,000 checkouts. Reruns reuse the same fixture batches and queue a search refresh. Enable `ALLOW_TEST_ACCOUNTS=true` only in an isolated local test backend to let fixture users sign in with `ToscaTest2026!`.

| Workspace         | Sign-in path      | Example fixture account        |
| ----------------- | ----------------- | ------------------------------ |
| Customer          | `/login`          | `buyer001@seed.tosca.invalid`  |
| Merchant owner    | `/merchant/login` | `owner01@seed.tosca.invalid`   |
| Merchant employee | `/merchant/login` | `staff01-1@seed.tosca.invalid` |
| Admin             | `/admin/login`    | `admin@seed.tosca.invalid`     |

### API documentation and built frontend

Set `SWAGGER_ENABLED=true` and restart the backend to serve Swagger UI at `/api/docs/` and OpenAPI JSON at `/api/openapi.json`. Open Swagger on your configured `APP_URL` and sign in for operations that require a browser session. The [bundled OpenAPI spec](../backend/openapi.json) is also available in the repository.

To serve the built storefront from Axum, run `bun run build` in `frontend/`, set `APP_URL=http://127.0.0.1:8080` in `backend/.env`, then restart the backend and open that address.

### Prepare an existing catalog

From `backend/`, run this with the current service endpoints and search namespace configured:

```powershell
cargo run --release --locked -- --prepare-search
```

This applies migrations and prepares the index data, then exits. Start the API normally afterward so the background workers can process subsequent outbox changes and remaining model work.

## Author’s note

I built Tosca Market with AI assistance. I’m a backend developer, and I came into this project without experience in Rust or Svelte. I’ve taken it seriously as a way to learn, test my intuition, and get comfortable with tools and ideas I hadn’t worked with before. 🙂

I’m interested in e-commerce because checkout is only one part of it. I wanted to see how a marketplace handles lots of users and requests, gives people relevant recommendations, and still feels smooth to use. Building this made me read more, revisit what I thought I knew, and pick an NER model and an embedding model for the first time. I’m still curious about how fast the app can respond and how much RAM I can save along the way.

## Things I’d like to explore next

- **Change data capture (CDC).** Explore binlog-based CDC alongside the current MariaDB outbox and background workers.
- **Notifications.** Build out delivery and preferences beyond the existing in-app notification list.
- **Complete shipping tracking.** Integrate carrier updates and show a fuller timeline after checkout.
- **Whatever comes to mind tomorrow, next month, or some other day.** :D
