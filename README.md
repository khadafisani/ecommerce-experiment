# Tosca Market

A compact Indonesian marketplace with a Svelte storefront and separate merchant and admin workspaces.

| Folder      | Contents                                                                               |
| ----------- | -------------------------------------------------------------------------------------- |
| `frontend/` | Svelte 5.59.2, Bun 1.4.5, Vite, and UI assets                                          |
| `backend/`  | Rust 1.100.1, Axum 0.8.9, MariaDB migrations, demo fixtures, and backend configuration |

## Run locally

### 1. Install the prerequisites

| Dependency         | Download and setup                                                                                                                                                                                                                                      |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Git                | Install Git if you need to clone the repository. [Git downloads](https://git-scm.com/downloads/)                                                                                                                                                        |
| Rust 1.100.1       | Install with `rustup`. The backend pins the toolchain in [`rust-toolchain.toml`](backend/rust-toolchain.toml). On Windows, install the Visual Studio C++ Build Tools if prompted by the installer. [Install Rust](https://rust-lang.org/tools/install/) |
| Bun 1.4.5          | Use Bun to install frontend dependencies and run Vite. [Bun downloads](https://bun.com/), [v1.4.5 release](https://github.com/oven-sh/bun/releases/tag/bun-v1.4.5)                                                                                      |
| MariaDB 12.3.4     | Choose the server package for your platform. On Windows, the MSI can install MariaDB as a service. Set a root password and enable TCP/IP on port `3306` during setup. [Download MariaDB](https://mariadb.org/download/?t=mariadb&p=mariadb&r=12.3.4)    |
| Qdrant 1.20.2 | Run the Qdrant server with REST port `6333` and gRPC port `6334`. The backend connects over gRPC. [Qdrant releases](https://github.com/qdrant/qdrant/releases/tag/v1.20.2) |
| Meilisearch 1.59.0 | Run the native executable on port `7700` or use `getmeili/meilisearch:v1.59.0`. [Meilisearch v1.59.0](https://github.com/meilisearch/meilisearch/releases/tag/v1.59.0) |

To clone the repository and enter the project root, run the following commands.

```powershell
git clone https://github.com/khadafisani/ecommerce-experiment.git
cd ecommerce-experiment
```

### 2. Start MariaDB, Qdrant, and Meilisearch

Start MariaDB on `127.0.0.1:3306` and Qdrant on `127.0.0.1:6333` and `127.0.0.1:6334`. On Windows, start the Meilisearch executable from a directory where it can persist its data.

```powershell
.\meilisearch-windows-amd64.exe --http-addr 127.0.0.1:7700 --max-indexing-memory 512MiB --max-indexing-threads 2
```

The indexing memory option sets the indexer's working memory budget. Process memory also includes search and memory-mapped data. Verify that the services are ready. [Meilisearch health](http://127.0.0.1:7700/health), [Qdrant readiness](http://127.0.0.1:6333/readyz)

### 3. Configure and start the backend

From the project root, create `backend/.env` from the example if you have not configured it yet.

```powershell
cd backend
Copy-Item .env.example .env
```

Edit `backend/.env` before starting the API.

- Set `DATABASE_URL` to your MariaDB connection URL, for example `mysql://root:YOUR_PASSWORD@127.0.0.1:3306/tosca_market`. Percent-encode reserved characters in the password. The database user needs permission to create the named database if it is missing and to apply migrations. Remote MariaDB connections require `ssl-mode=VERIFY_IDENTITY` and a trusted server certificate.
- Set `DATABASE_POOL_MAX_CONNECTIONS` to the maximum number of MariaDB connections per backend process. It defaults to `100`.
- Set `JWT_SECRET` to a randomly generated value of at least 32 bytes. Run `[guid]::NewGuid().ToString('N') + [guid]::NewGuid().ToString('N')` in PowerShell and paste the result into `.env`.
- Set `APP_URL` to the exact storefront origin, including any port. Outside loopback development it must use HTTPS. Browser writes are checked against this origin and JWTs use HttpOnly cookies.
- Set `MEILI_URL=http://127.0.0.1:7700` and `QDRANT_GRPC_URL=http://127.0.0.1:6334`. If authentication is enabled, set `MEILI_KEY` to a backend key with index creation, search, settings, document write and delete, and task read permissions. Set `QDRANT_API_KEY` to the Qdrant key. Give each MariaDB catalog its own `SEARCH_NAMESPACE`. Use the same namespace across replicas of one catalog.
- To seed an administrator, set both `ADMIN_EMAIL` and `ADMIN_PASSWORD`. For a sample storefront, set `DEMO_CATALOG=true`. Set `MANUAL_PAYMENT_INSTRUCTIONS` if you want custom instructions shown to buyers after ordering.

Run `cargo run` from `backend/`. Startup creates the database if needed, applies migrations, and prepares the search indexes before the API starts listening on `127.0.0.1:8080`. Wait for the `Tosca Market ready` log message.

### 4. Start the frontend

In a new terminal at the project root, run the following commands.

```powershell
cd frontend
bun install --frozen-lockfile
bun run dev
```

Open the [development storefront](http://localhost:5173). Vite forwards API and upload requests to port `8080`.

To serve a built storefront through Axum, run `bun run build` from `frontend/`, set `APP_URL=http://127.0.0.1:8080` in `backend/.env`, restart the API, and open [the backend URL](http://127.0.0.1:8080).

## Seed the local test marketplace

With `backend/.env` configured for your local database, run this from `backend/`.

```powershell
cargo run -- --seed-test
```

If the API is already running on Windows, use `cargo run --target-dir target/seed-tool -- --seed-test` to build the seed command separately.

The seed adds 24 shops, 768 products, 2,304 variants, 240 buyers, 48 shop employees, and 10,000 checkouts. Purchase dates span about four years, with more activity in recent months. Seeded listings display product initials in place of fixture photos. The original checkout scenarios, tracking, reviews, returns, notifications, and moderation queues are included. An existing 1,800-checkout seed receives 8,200 additional checkouts. Reruns reuse the same two batches and queue a refresh of their Meilisearch and Qdrant projections.

Set `ALLOW_TEST_ACCOUNTS=true` only on the isolated local development backend to sign in to fixture accounts with `ToscaTest2026!`. Fixture sign-in and existing fixture sessions are disabled by default.

| Sign in              | Email                          | What to test                                                                  |
| -------------------- | ------------------------------ | ----------------------------------------------------------------------------- |
| Customer             | `buyer001@seed.tosca.invalid`  | Order history, saved addresses, unavailable cart items, tracking and returns  |
| Merchant owner       | `owner01@seed.tosca.invalid`   | Product pagination, sales charts, order fulfillment and team management       |
| Merchant employee    | `staff01-1@seed.tosca.invalid` | Pagi Studio orders and product actions                                        |
| Admin                | `admin@seed.tosca.invalid`     | Moderation, manual payments, user and shop management, and marketplace charts |
| Suspended customer   | `buyer240@seed.tosca.invalid`  | Blocked customer sign-in                                                      |
| Suspended shop owner | `owner24@seed.tosca.invalid`   | Blocked merchant sign-in                                                      |

## Workspaces

- Customer sign-in and registration live at `/login` and `/register`. Guest orders are accessible from the browser that placed them while its guest session is valid.
- When updating from the previous browser-storage session format, registered users sign in again. A valid existing guest session can move to the cookie format on the same browser.
- Merchant sign-in and registration live at `/merchant/login` and `/merchant/register`. Existing customers can open a shop at `/merchant`. In the merchant workspace, owners use **Team** to create employee accounts, deactivate or reactivate shop access, and reset passwords for accounts dedicated to their shop. A password reset revokes the employee's existing sessions.
- Admin sign-in lives at `/admin/login`. Admins approve taxonomy and products, manage users and shops, moderate reviews, configure couriers, and confirm manual payments under **Manual payments**.
- Unpaid checkouts reserve stock for 24 hours by default. Set `PAYMENT_HOLD_HOURS` from 1 to 720 to match your manual payment window. Expired unpaid checkouts are cancelled and their stock is returned automatically.
- Each upload is limited to 10 MiB. Before upload, the browser resizes images larger than that to at most 1,440 pixels on their longest side. The server still generates its responsive image sizes. MP4 and WebM files must already fit within 10 MiB.
- Shipping is Rp 1,000 per kg, calculated separately for each shop. Tax defaults to zero for development and can be configured in basis points. Merchants enter tracking details manually. QRIS and bank logos are disabled placeholders for future gateway integration.
- For password recovery, configure `SMTP_URL`, `SMTP_FROM`, and `APP_URL`.

## Recommendations and semantic search

- Set `RECOMMENDATIONS_ENABLED=true` to enable **For you** and personalized recommendations on product pages. The API accepts `product_id`, `category_id`, `shop_id`, `min_price`, `max_price`, and `sort` (`relevance`, `newest`, `price_asc`, or `price_desc`). Responses are private and excluded from HTTP caching.
- Qdrant ranks listings using recent views and cart activity, order history, and related items bought together in paid checkouts. Products from eligible checkouts in the last 30 days are excluded across recommendation and Explore pages. MariaDB checks live availability and prices. Account activity is retained for 90 days and guest browser activity for 30 days.
- Explore blends up to four recent categories using batches of product IDs in Qdrant. Recent carts and orders carry more weight than views, and repeat views of the same product count once. Personalized products appear first, followed by products trending over seven days and the catalog in newest-first order. Shoppers can switch to **Newest**. The feed uses a signed cursor across backend replicas.
- Set `SEMANTIC_SEARCH_ENABLED=true` to combine Qdrant BM25 and multilingual E5 for submitted queries with weaker lexical matches. Either feature flag initializes the local model. `EMBEDDINGS_DEVICE=directml` enables larger batches on Windows and falls back to CPU if initialization fails. Use `HF_HOME` to prewarm the model cache.

### Compress existing search embeddings

MariaDB stores new listing and canonical product embeddings as Zstandard-compressed, little-endian `f32` values. The search workers can read either format during conversion.

1. Stop any backend running the previous code. From `backend/`, run `cargo run --release -- --compress-product-embeddings` for listings or `cargo run --release -- --compress-canonical-embeddings` for canonical products. Each command converts the existing JSON vectors in batches, verifies every vector bit for bit, and can be rerun after an interruption.
2. On a file-per-table InnoDB deployment, reclaim space after conversion by rebuilding the converted table. Use `ALTER TABLE product_embeddings FORCE, ALGORITHM=INPLACE, LOCK=NONE;` for listings or the same statement on `search_canonical_products` for canonical products. The rebuild needs temporary disk space.

## Search indexes

- On Windows x64, the backend runs Fastino GLiNER in-process by default. Other platforms use the configured HTTP extraction endpoint.
- Meilisearch stores compact keyword phrases, validated aliases, and shop names for autocomplete. It prioritizes prefixes, allows one typo from four characters, and preserves numeric model details. With `SEMANTIC_SEARCH_ENABLED=true`, the background worker upgrades existing keyword documents and backfills one E5 embedding per indexed phrase. Multiword queries can use these embeddings when lexical autocomplete returns no matches.
- Qdrant handles submitted searches across listing, shop, and canonical product projections. When semantic search is enabled, it can use canonical E5 vectors for weak lexical matches. Qdrant also serves recommendations. Its vectors and HNSW graphs use the `cold` memory tier with `turbo8` vector storage.
- MariaDB is the source of truth for visibility, price, and same-variant storage and condition checks. Background workers publish the MariaDB outbox and acknowledge changes after the destination confirms the write.
- Moka caches recommendation IDs and category shortcuts in each backend process with a 60-second TTL and an 8 MiB serialized-entry budget. Category shortcut writes invalidate the local cache immediately. Other replicas see the update when their cached copies expire.

### Run Fastino on Intel Arc

From `backend/` in Windows x64 PowerShell, run the setup once to download and verify the pinned model and OpenVINO plugin. Then start the backend as usual.

```powershell
.\setup-gliner.ps1
cargo run --release --locked
```

GLiNER loads on the first queued extraction and logs `local GLiNER extractor ready` with `device="openvino:GPU"`. It shares the backend's ONNX Runtime environment with E5 and runs both of its graphs on OpenVINO with CPU fallback disabled. E5 still uses its configured provider. `GLINER_ASSET_DIR` overrides the default `backend/gliner-assets` directory.

### Roll back to the Python Fastino worker

Set `SEARCH_GLINER_MODE=http` and `SEARCH_GLINER_URL=http://127.0.0.1:11439` in the backend environment. Start the Python worker on port `11439` and restart the backend. For a new Python GPU environment, run these commands from `backend/`.

```powershell
py -3.12 -m venv "$env:LOCALAPPDATA\ToscaMarket\gliner-xpu"
$glinerGpuPython = "$env:LOCALAPPDATA\ToscaMarket\gliner-xpu\Scripts\python.exe"
& $glinerGpuPython -m pip install -r gliner-requirements.txt
& $glinerGpuPython gliner_worker.py --device xpu --port 11439 --batch-size 16
```

To run the Python CPU worker as the primary, use `--port 11439`. In HTTP mode, an optional second worker on port `11435` can serve as a fallback when `SEARCH_GLINER_FALLBACK_URL=http://127.0.0.1:11435` is set. With a fallback configured, the backend waits 30 seconds before retrying the primary after a failed request.

```powershell
py -3.12 -m venv "$env:LOCALAPPDATA\ToscaMarket\gliner"
$glinerPython = "$env:LOCALAPPDATA\ToscaMarket\gliner\Scripts\python.exe"
& $glinerPython -m pip install torch --index-url https://download.pytorch.org/whl/cpu
& $glinerPython -m pip install -r gliner-common-requirements.txt
& $glinerPython gliner_worker.py --port 11439
```

The GPU requirements pin PyTorch 2.14.1 because 2.15.0 has an indexing regression on Meteor Lake and Arrow Lake integrated GPUs. [PyTorch issue](https://github.com/pytorch/pytorch/issues/201672)

### Migrate an existing catalog

1. Stop the previous backend and set the Meilisearch endpoint, key, and namespace in `backend/.env`.
2. Run `cargo run --release --locked -- --prepare-search` from `backend/`. This applies migrations and populates `<namespace>_search_keywords_v1` and `<namespace>_search_shops_v1` in Meilisearch, along with the listing, shop, and canonical product collections in Qdrant. The backend reuses valid stored embeddings and drains pending extraction and embedding jobs after startup.
3. Start the backend and verify keyword and shop suggestions while typing and product and shop results after submitting a query.
