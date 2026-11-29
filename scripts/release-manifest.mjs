import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const dir = process.argv[2];
if (!dir) throw new Error("用法：pnpm release:manifest <包含 MSI、RPM 及对应 .sig 的目录>");
const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
const { productName, version } = config;
const tag = `v${version}`;
const base = new URL(`../../download/${tag}/`, config.plugins.updater.endpoints[0]);
const files = readdirSync(dir, { withFileTypes: true }).filter(entry => entry.isFile()).map(entry => entry.name);

function asset(prefix, suffix) {
  const matches = files.filter(name => name.startsWith(prefix) && name.endsWith(suffix));
  if (matches.length !== 1) throw new Error(`目录中应有一个 ${prefix}*${suffix}，实际找到 ${matches.length} 个`);
  const name = matches[0];
  const signature = readFileSync(join(dir, name + ".sig"), "utf8").trim();
  if (!signature) throw new Error(`${name}.sig 为空`);
  return { url: new URL(encodeURIComponent(name), base).href, signature };
}

const manifest = {
  version,
  notes: `Quelplan ${tag}`,
  pub_date: new Date().toISOString(),
  platforms: {
    "windows-x86_64": asset(`${productName}_${version}_x64_`, ".msi"),
    "linux-x86_64": asset(`${productName}-${version}-`, ".x86_64.rpm"),
  },
};
const output = join(dir, "latest.json");
writeFileSync(output, JSON.stringify(manifest, null, 2) + "\n");
console.log(output);
