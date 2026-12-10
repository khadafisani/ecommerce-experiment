import { copyFile, cp, mkdir, readFile, writeFile } from "node:fs/promises";
import { posix } from "node:path";
import MarkdownIt from "markdown-it";

const root = new URL("../../", import.meta.url);
const dist = new URL("./dist/", import.meta.url);
const flowLogos = "assets/system-flow/";
const repo = "https://github.com/khadafisani/ecommerce-experiment";
const md = new MarkdownIt();
const escape = md.utils.escapeHtml;
const slug = (title) => title.toLowerCase().replace(/[’']/g, "").replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
const read = (path) => readFile(new URL(path, root), "utf8");
const [readme, project, changelog, manifest] = await Promise.all(
  ["README.md", "docs/PROJECT.md", "docs/CHANGELOG.md", "backend/Cargo.toml"].map(read),
);

const appVersion = manifest.match(/^version\s*=\s*"([^"]+)"/m)?.[1];
if (!appVersion) throw new Error("App version missing in backend/Cargo.toml");

function sections(markdown, level) {
  const lines = markdown.split(/\r?\n/);
  const tokens = md.parse(markdown, {});
  const headings = tokens.flatMap((token, index) =>
    token.type === "heading_open" && token.tag === level
      ? [{ title: tokens[index + 1].content, line: token.map[0] }]
      : [],
  );
  return headings.map(({ title, line }, index) => ({
    title,
    body: lines.slice(line + 1, headings[index + 1]?.line).join("\n").trim(),
  }));
}

function requiredSection(group, title) {
  const section = group.find((item) => item.title === title);
  if (!section) throw new Error(`Missing Markdown section: ${title}`);
  return section.body;
}

const sectionLinks = [
  ["overview", "Overview"],
  ["run-locally", "Run locally"],
  ["stack-and-architecture", "Stack and architecture"],
  ["models-and-gpu-setup", "Models and GPU setup"],
  ["configuration", "Configuration"],
  ["local-development-options", "Local development"],
  ["authors-note", "Author’s note"],
];

md.renderer.rules.heading_open = (tokens, index, options, env, renderer) => {
  tokens[index].attrSet("id", slug(tokens[index + 1].content));
  return renderer.renderToken(tokens, index, options);
};

md.renderer.rules.link_open = (tokens, index, options, { source }, renderer) => {
  const token = tokens[index];
  const href = token.attrGet("href");
  if (href && !/^(?:[a-z][a-z+.-]*:|#|\/\/)/i.test(href)) {
    const [path, hash] = href.split("#", 2);
    const target = posix.normalize(posix.join(posix.dirname(source), path));
    const deployedPath = {
      "README.md": "index.html#run-locally",
      "docs/PROJECT.md": `index.html#${hash || "overview"}`,
      "docs/CHANGELOG.md": "changelog.html",
    }[target];
    token.attrSet("href", deployedPath ?? `${repo}/blob/main/${target}${hash ? "#" + hash : ""}`);
  }
  return renderer.renderToken(tokens, index, options);
};

md.renderer.rules.table_open = () => '<div class="table-scroll" role="region" aria-label="Reference table" tabindex="0"><table>';
md.renderer.rules.table_close = () => "</table></div>\n";

function diagramNode(name, role) {
  return `<div class="diagram-node"><strong>${name}</strong><span>${role}</span></div>`;
}

function architectureDiagram() {
  return `<figure class="diagram" aria-labelledby="system-flow-title">
    <figcaption class="eyebrow" id="system-flow-title">System flow</figcaption>
    ${diagramNode("Browser", "Svelte storefront and workspaces")}
    <p class="diagram-connector">↓ API requests</p>
    ${diagramNode("API", "Rust and Axum · Moka cache")}
    <p class="diagram-connector">↓ Live reads, search, and model inference</p>
    <div class="diagram-services">
      ${diagramNode("MariaDB", "Catalog, stock, and outbox")}
      ${diagramNode("Meilisearch", "Autocomplete")}
      ${diagramNode("Qdrant", "Search and recommendations")}
      ${diagramNode("In-process models", "GLiNER 2.5 INT8 and EmbeddingGemma 2")}
    </div>
    <p class="diagram-connector diagram-background">↓ Background updates from the outbox</p>
    ${diagramNode("Background workers", "MariaDB outbox → models → Meilisearch and Qdrant")}
  </figure>\n`;
}

md.renderer.rules.fence = (tokens, index) => {
  const { info, content } = tokens[index];
  if (info === "mermaid") return architectureDiagram();
  return `<div class="code-block">
    <div class="code-bar"><span>${escape(info || "Code")}</span><button type="button" data-copy hidden>Copy</button></div>
    <pre tabindex="0"><code>${escape(content)}</code></pre>
  </div>\n`;
};

const render = (markdown, source) => md.render(markdown, { source });
const local = (markdown) => render(markdown, "README.md");
const technical = (markdown) => render(markdown, "docs/PROJECT.md");
const changeNotes = (markdown) => render(markdown, "docs/CHANGELOG.md");

function sectionNav() {
  return sectionLinks.map(([id, label]) => `<a href="#${id}">${label}</a>`).join("\n");
}

function page(title, active, content) {
  const nav = [
    ["index.html", "Documentation"],
    ["changelog.html", "Changelog"],
    [repo, "GitHub"],
  ].map(([href, label]) => `<a href="${href}"${active === label ? ' aria-current="page"' : ""}>${label}</a>`).join("\n");
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="description" content="Tosca Market technical documentation and project changelog.">
  <title>${title} | Tosca Market</title>
  <link rel="stylesheet" href="styles.css">
  <script defer src="site.js"></script>
</head>
<body>
  <a class="skip-link" href="#main">Skip to content</a>
  <header class="site-header">
    <a class="brand" href="index.html"><span aria-hidden="true">◈</span> Tosca Market</a>
    <nav aria-label="Primary" class="primary-nav">${nav}</nav>
    <details class="mobile-menu">
      <summary>Menu <span aria-hidden="true">☰</span></summary>
      <nav aria-label="Mobile navigation">
        ${nav}
        ${active === "Documentation" ? `<div class="mobile-sections">${sectionNav()}</div>` : ""}
      </nav>
    </details>
  </header>
  ${content}
  <p class="sr-only" role="status" id="copy-status"></p>
</body>
</html>
`;
}

function docsSection(index, body, extra = "") {
  const [id, name] = sectionLinks[index];
  return `<section class="docs-section" id="${id}" aria-labelledby="${id}-title">
    <h2 id="${id}-title">${name}${extra}</h2>
    ${body}
  </section>`;
}

const quickstart = sections(readme, "h2");
const reference = sections(project, "h2");
const ref = (title) => requiredSection(reference, title);
const documentation = page("Documentation", "Documentation", `
  <div class="docs-layout">
    <aside class="docs-sidebar">
      <nav aria-label="On this page" data-section-nav>
        <p class="eyebrow">On this page</p>
        ${sectionNav()}
      </nav>
    </aside>
    <main id="main" class="docs-main">
      <header class="page-lead">
        <p class="eyebrow">Tosca Market / Documentation</p>
        <h1>Build, run, understand.</h1>
        <p class="lead">A practical guide to the marketplace, its local development setup, and the path a request takes through the system.</p>
        <a class="primary-action" href="#run-locally">Run locally</a>
      </header>
      <div class="prose">
        ${docsSection(0, technical(ref("What the marketplace does")))}
        ${docsSection(1, local(requiredSection(quickstart, "Run locally")))}
        ${docsSection(2, local(requiredSection(quickstart, "Stack")) + technical(ref("How the system fits together")) + technical(`### Technology stack\n\n${ref("Technology stack")}`))}
        ${docsSection(3, technical(ref("Models and GPU setup")))}
        ${docsSection(4, `<h3 id="backend-environment-variables">Backend environment variables</h3>${technical(ref("Backend environment variables"))}<h3 id="qdrant-configuration">Qdrant configuration</h3>${technical(ref("Qdrant configuration"))}`)}
        ${docsSection(5, technical(ref("Local development options")))}
        ${docsSection(6, technical(ref("Author’s note")) + `<h3 id="things-id-like-to-explore-next">Things I’d like to explore next</h3>${technical(ref("Things I’d like to explore next"))}`, " and future work")}
      </div>
    </main>
  </div>`);

const changelogSections = sections(changelog, "h2");
const history = sections(requiredSection(changelogSections, "Project history"), "h3");
const releaseNotes = changelogSections.filter(({ title }) => /^\d+\.\d+\.\d+/.test(title));
const inDevelopment = releaseNotes.some(({ title }) => title === `${appVersion} (in development)`);
const changelogPage = page("Changelog", "Changelog", `
  <main id="main" class="changelog-main">
    <header class="page-lead">
      <p class="eyebrow">Tosca Market / Changelog</p>
      <h1>What’s changed.</h1>
      <p class="lead">A record of the marketplace’s search, model, API, and product changes. Entries use Git commit dates.</p>
      <div class="version-row">
        <strong>${escape(appVersion)}</strong>
        ${inDevelopment ? '<span class="status">In development</span>' : ""}
      </div>
      <p class="version-source">Version sourced from <code>backend/Cargo.toml</code></p>
    </header>
    <div class="prose">
      ${releaseNotes.map(({ title, body }) => `
      <section class="release-note"><h2>${escape(title)}</h2>${changeNotes(body)}</section>`).join("")}
      <section class="history" aria-labelledby="project-history">
        <h2 id="project-history">Project history</h2>
        ${history.map(({ title: heading, body }) => {
          const [date, title] = heading.split(" — ");
          if (!date || !title) throw new Error(`Changelog headings must use a date and title: ${heading}`);
          return `<article class="history-entry" id="${slug(title)}">
            <p class="entry-date">${escape(date)}</p>
            <div><h3>${escape(title)}</h3>${changeNotes(body)}</div>
          </article>`;
        }).join("")}
      </section>
      <section class="release-note" aria-labelledby="versioning"><h2 id="versioning">Versioning</h2>
        ${changeNotes(requiredSection(changelogSections, "Versioning"))}
      </section>
    </div>
  </main>`);

await mkdir(dist, { recursive: true });
await Promise.all([
  writeFile(new URL("index.html", dist), documentation),
  writeFile(new URL("changelog.html", dist), changelogPage),
  copyFile(new URL("site.js", import.meta.url), new URL("site.js", dist)),
  cp(new URL(`docs/${flowLogos}`, root), new URL(flowLogos, dist), { recursive: true }),
]);
