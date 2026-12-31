# Tosca Market

Tosca Market is an experimental Indonesian marketplace with a storefront for shoppers and separate workspaces for merchants and admins. It covers browsing, autocomplete, recommendations, guest checkout, and manual payments, plus the merchant and admin work that happens after an order is placed.

For the system flow, stack decisions, AI models, configuration reference, and author’s note, see the [project documentation](docs/PROJECT.md).

For recent changes and version history, see the [changelog](docs/CHANGELOG.md).

## Stack

| Component                          | Role                                                            |
| ---------------------------------- | --------------------------------------------------------------- |
| Rust 1.100.1 and Axum 0.8.9        | HTTP API and background workers                                 |
| Svelte 5.60.2, Vite, and Bun 1.4.5 | Storefront, merchant workspace, and admin workspace             |
| MariaDB 12.3.4                     | Products, stock, accounts, orders, and the transactional outbox |
| Qdrant 1.21.0                      | Submitted search, vector indexes, and recommendations           |
| Meilisearch 1.60.2                 | Keyword and shop autocomplete                                   |
| Moka 0.12.16                       | Bounded cache inside each backend process                       |

## Run locally

### 1. Clone the repository and install the tools

```powershell
git clone https://github.com/khadafisani/ecommerce-experiment.git
cd ecommerce-experiment
```

Install Rust with rustup and install the pinned Bun version. On Windows, install the Visual Studio C++ Build Tools if prompted by the Rust installer. [Rust installation](https://www.rust-lang.org/tools/install/), [Bun v1.4.5](https://github.com/oven-sh/bun/releases/tag/bun-v1.4.5)

### 2. Start the databases

| Service     | Local address                                           | Download                                                                               |
| ----------- | ------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| MariaDB     | `127.0.0.1:3306`                                        | [MariaDB 12.3.4](https://mariadb.org/download/?t=mariadb&p=mariadb&r=12.3.4)           |
| Qdrant      | `127.0.0.1:6333` for HTTP and `127.0.0.1:6334` for gRPC | [Qdrant v1.21.0](https://github.com/qdrant/qdrant/releases/tag/v1.21.0)                |
| Meilisearch | `127.0.0.1:7700`                                        | [Meilisearch v1.60.2](https://github.com/meilisearch/meilisearch/releases/tag/v1.60.2) |

On Windows, you can run Qdrant and Meilisearch natively. Start them from directories where they can persist their data. See the [Qdrant configuration example](docs/PROJECT.md#qdrant-configuration). For Meilisearch, this command gives the indexer a 512 MiB working memory budget and two threads.

```powershell
.\meilisearch-windows-amd64.exe --http-addr 127.0.0.1:7700 --max-indexing-memory 512MiB --max-indexing-threads 2
```

Check the services before starting the backend. [Qdrant readiness](http://127.0.0.1:6333/readyz), [Meilisearch health](http://127.0.0.1:7700/health)

### 3. Configure and start the backend

From the repository root, copy the example if you haven’t already set up `backend/.env`.

```powershell
cd backend
Copy-Item .env.example .env
```

- Set `DATABASE_URL` to your MariaDB connection URL. Percent-encode reserved characters in the password. The database user needs permission to apply migrations and create the database if it is missing.
- Generate a random `JWT_SECRET` of at least 32 bytes. In PowerShell, run `[guid]::NewGuid().ToString('N') + [guid]::NewGuid().ToString('N')` and paste the result into `.env`.
- Match `APP_URL` to the storefront origin you open in the browser. The Vite default is `http://localhost:5173`.
- Set `QDRANT_GRPC_URL` and `MEILI_URL` if the service addresses differ from the example. Set their API keys if enabled and use a distinct `SEARCH_NAMESPACE` for each catalog sharing these services. Set `MEILI_ENABLE=false` when running only Qdrant indexing and embedding generation; autocomplete and Meilisearch synchronization are disabled in that mode. The older `MEILI_ENABLED` name is also supported.

For local named-entity recognition on Windows x64 with Intel Arc, run `.\setup-gliner.ps1` from `backend/` before starting the API. Semantic search and recommendations also need the Harrier OSS v1 270M Q8_0 asset and the Rust-benchmarked llama.cpp Vulkan runtime. The local models load inside the backend process. [Model setup and migration steps](docs/PROJECT.md#models-and-gpu-setup)

```powershell
cargo run --release --locked
```

Wait for `Tosca Market ready`. Startup applies migrations and prepares search indexes before the API listens on `127.0.0.1:8080`. A first-time catalog backfill can take a while.

### 4. Start the frontend

In a second terminal, from the repository root:

```powershell
cd frontend
bun install --frozen-lockfile
bun run dev
```

Vite proxies API and upload requests to port `8080`. Open the [development storefront](http://localhost:5173).

For sample data, API docs, or serving the built frontend from Axum, see [local development options](docs/PROJECT.md#local-development-options).

## Build the documentation website

From the repository root, build and preview the documentation and changelog.

```powershell
cd docs/site
npm ci
npm run build
npm run preview
```

Open [the documentation preview](http://127.0.0.1:4173). The build writes the static site to `docs/site/dist/` and reads the app version from `backend/Cargo.toml`.
