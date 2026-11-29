// Testes do Model.js (validação de dados vindos de fora). Rodar: node shell-plugin/tests/model.test.js
const fs = require("fs")
const path = require("path")
const assert = require("assert")
const src = fs.readFileSync(path.join(__dirname, "..", "Model.js"), "utf8").replace(".pragma library", "")
const M = {}
new Function("M", src + "\nM.parse=parse;M.parseListing=parseListing;M.parseEstimate=parseEstimate;M.defaultPair=defaultPair;M.joinPath=joinPath;M.stateGlyph=stateGlyph;")(M)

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

console.log(n + " testes ok")
