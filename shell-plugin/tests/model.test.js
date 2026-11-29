// Testes do Model.js (validação de dados vindos de fora). Rodar: node shell-plugin/tests/model.test.js
const fs = require("fs")
const path = require("path")
const assert = require("assert")
const src = fs.readFileSync(path.join(__dirname, "..", "Model.js"), "utf8").replace(".pragma library", "")
const M = {}
new Function("M", src + "\nM.parse=parse;M.parseListing=parseListing;M.parseEstimate=parseEstimate;M.defaultPair=defaultPair;M.joinPath=joinPath;M.stateGlyph=stateGlyph;M.parseVersions=parseVersions;")(M)

let n = 0
function t(name, f) { f(); n++; console.log("ok -", name) }

t("ls válido", () => {
  const l = M.parseListing(JSON.stringify({ pair: "od", listing: { path: "P", state: "pinned", total: 3,
    items: [{ name: "Sub", dir: true, size: 0, state: "pinned" }, { name: "a.txt", dir: false, size: 10, state: "offline" }] } }))
  assert.strictEqual(l.pair, "od")
  assert.strictEqual(l.total, 3)
  assert.deepStrictEqual(l.items.map(i => [i.name, i.dir, i.state]), [["Sub", true, "pinned"], ["a.txt", false, "offline"]])
})

t("ls truncado ou inválido vira null", () => {
  assert.strictEqual(M.parseListing('{"pair":"od","listing":{"items":['), null)
  assert.strictEqual(M.parseListing("null"), null)
  assert.strictEqual(M.parseListing('{"pair":"od"}'), null)
})

t("ls malicioso é saneado", () => {
  const big = Array.from({ length: 900 }, (_, i) => ({ name: "f" + i, size: 1, state: "cloud" }))
  const evil = [{ name: "../../etc/passwd" }, { name: "a/b" }, { name: ".." }, { name: "" }, null, 5,
    { name: "x".repeat(1000), size: -5, state: "<script>", dir: "sim" }]
  const l = M.parseListing(JSON.stringify({ pair: "od", listing: { path: "", total: -1, items: evil.concat(big) } }))
  assert.ok(l.items.length <= 500)
  assert.ok(l.items.every(i => !i.name.includes("/") && i.name !== ".." && i.name !== ""))
  const x = l.items[0]
  assert.strictEqual(x.name.length, 300, "nome limitado")
  assert.strictEqual(x.size, 0)
  assert.strictEqual(x.state, "cloud")
  assert.strictEqual(x.dir, false)
  assert.ok(l.total >= l.items.length)
})

t("estimativa", () => {
  const e = M.parseEstimate(JSON.stringify({ to: "mirror", reuse_files: 2, download_bytes: 38e9, free_bytes: 1e9, needed_bytes: 41.8e9, fits: false }))
  assert.strictEqual(e.to, "mirror")
  assert.strictEqual(e.fits, false)
  assert.strictEqual(e.downloadBytes, 38e9)
  assert.strictEqual(M.parseEstimate('{"to":"outro"}'), null)
  assert.strictEqual(M.parseEstimate("{"), null)
  assert.strictEqual(M.parseEstimate(JSON.stringify({ to: "on-demand", fits: "true" })).fits, false)
})

t("status com conta e troca de modo", () => {
  const d = M.parse(JSON.stringify({ version: 2, overall: "syncing", pairs: {
    od: { account: "eusener-2", state: "syncing", switching: "mirror" }, x: { state: "idle", switching: "rm -rf" } } }))
  assert.strictEqual(d.pairs[0].account, "eusener-2")
  assert.strictEqual(d.pairs[0].switching, "mirror")
  assert.strictEqual(d.pairs[1].switching, "")
})

t("caminhos e ícones", () => {
  assert.strictEqual(M.joinPath("/home/u/OneDrive/", "P/a"), "/home/u/OneDrive/P/a")
  assert.strictEqual(M.joinPath("/home/u/OneDrive", ""), "/home/u/OneDrive")
  assert.notStrictEqual(M.stateGlyph("cloud", true), M.stateGlyph("cloud", false))
})

t("par padrão com modo escolhido", () => {
  const acc = { name: "eusener", provider: "gdrive" }
  const pairs = [{ name: "drive", local: "/home/u/GoogleDrive" }]
  assert.ok(!M.defaultPair(acc, pairs).args.includes("--on-demand"), "Google: espelho por padrão")
  const od = M.defaultPair(acc, pairs, "on-demand")
  assert.ok(od.args.includes("--on-demand"))
  assert.strictEqual(od.local, "~/GoogleDrive-eusener")
  assert.ok(M.defaultPair({ name: "x", provider: "onedrive" }, []).onDemand, "OneDrive: sob demanda por padrão")
  assert.ok(!M.defaultPair({ name: "x", provider: "onedrive" }, [], "mirror").onDemand)
})

t("ls do espelho", () => {
  const l = M.parseListing(JSON.stringify({ pair: "drive", mode: "mirror", listing: { path: "", state: "synced", total: 2,
    items: [{ name: "a.txt", size: 3, state: "synced" }, { name: "b.txt", size: 1, state: "syncing" }] } }))
  assert.strictEqual(l.mirror, true)
  assert.deepStrictEqual(l.items.map(i => i.state), ["synced", "syncing"])
  assert.strictEqual(M.parseListing(JSON.stringify({ pair: "od", mode: "on-demand", listing: { items: [] } })).mirror, false)
})

t("versões válidas", () => {
  const v = M.parseVersions(JSON.stringify({ name: "a.txt", pending: false, versions: [
    { id: "3.0", current: true, modified_ms: 1795928588000, size: 2048, author: "Eu" },
    { id: "0B1x-_=!.y", current: false, modified_ms: 1, size: null, author: null }] }))
  assert.strictEqual(v.current, "3.0")
  assert.deepStrictEqual(v.versions.map(x => [x.id, x.current, x.size]), [["3.0", true, 2048], ["0B1x-_=!.y", false, -1]])
})

t("versões truncadas ou inválidas viram null", () => {
  assert.strictEqual(M.parseVersions('{"versions":[{"id":"1"'), null)
  assert.strictEqual(M.parseVersions('{"versions":"x"}'), null)
  assert.strictEqual(M.parseVersions("null"), null)
})

t("versões maliciosas são saneadas", () => {
  const evil = [{ id: "../../x", current: true }, { id: "1; rm -rf ~" }, { id: "--expect-current" .replace("--", "") + " x" },
    { id: "x".repeat(201) }, { id: 7 }, null, { id: "ok", current: true, author: "a".repeat(999), modified_ms: "ontem", size: -3 },
    { id: "dois", current: true }]
  const v = M.parseVersions(JSON.stringify({ versions: evil }))
  assert.deepStrictEqual(v.versions.map(x => x.id), ["ok", "dois"])
  assert.strictEqual(v.current, "ok", "só a primeira atual conta")
  assert.strictEqual(v.versions[1].current, false)
  assert.strictEqual(v.versions[0].author.length, 300)
  assert.strictEqual(v.versions[0].modifiedMs, 0)
  assert.strictEqual(v.versions[0].size, -1)
})

t("no máximo 100 versões", () => {
  const many = Array.from({ length: 250 }, (_, i) => ({ id: String(i), current: i === 0 }))
  assert.strictEqual(M.parseVersions(JSON.stringify({ versions: many })).versions.length, 100)
})

console.log(n + " testes ok")
