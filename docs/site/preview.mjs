import { createServer } from "node:http";
import { readdir, readFile } from "node:fs/promises";

const dist = new URL("./dist/", import.meta.url);
const host = "127.0.0.1";
const port = Number(process.env.DOCS_PORT || 4173);
const routes = new Map([
  ["/", ["index.html", "text/html; charset=utf-8"]],
  ["/index.html", ["index.html", "text/html; charset=utf-8"]],
  ["/changelog.html", ["changelog.html", "text/html; charset=utf-8"]],
  ["/styles.css", ["styles.css", "text/css; charset=utf-8"]],
  ["/site.js", ["site.js", "text/javascript; charset=utf-8"]],
]);

await readFile(new URL("styles.css", dist));
const logoDirectory = "assets/system-flow/";
for (const name of await readdir(new URL(logoDirectory, dist))) {
  if (!name.endsWith(".svg")) continue;
  const path = `${logoDirectory}${name}`;
  routes.set(`/${path}`, [path, "image/svg+xml"]);
}
createServer(async (request, response) => {
  const path = new URL(request.url, "http://localhost").pathname;
  const route = routes.get(path);
  if (!route) {
    response.writeHead(404).end("Not found");
    return;
  }
  try {
    const [file, type] = route;
    const data = await readFile(new URL(file, dist));
    response.writeHead(200, { "Content-Type": type, "Cache-Control": "no-cache" }).end(data);
  } catch {
    response.writeHead(500).end("Build the documentation before previewing it.");
  }
}).listen(port, host, () => console.log("Tosca Market docs at http://" + host + ":" + port + "/"));
