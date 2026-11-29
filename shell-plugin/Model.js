.pragma library

// Valida e limita o status.json vindo do daemon (dado não confiável).
var MAX_PAIRS = 16
var MAX_ACCOUNTS = 16
var MAX_STR = 300
var STATES = ["idle", "syncing", "paused", "offline", "error", "needs_confirm", "auth_expired"]
var FLOW_STATES = ["authorizing", "done", "failed", "cancelled"]

function str(v) {
  return typeof v === "string" ? v.slice(0, MAX_STR) : ""
}

function num(v) {
  return typeof v === "number" && isFinite(v) && v >= 0 ? v : 0
}

function state(v) {
  return STATES.indexOf(v) >= 0 ? v : "error"
}

function parse(text) {
  var doc
  try { doc = JSON.parse(text) } catch (e) { return null }
  if (!doc || typeof doc !== "object" || typeof doc.pairs !== "object" || doc.pairs === null) return null
  var pairs = []
  var names = Object.keys(doc.pairs).slice(0, MAX_PAIRS)
  for (var i = 0; i < names.length; i++) {
    var p = doc.pairs[names[i]] || {}
    pairs.push({
      name: str(names[i]),
      provider: str(p.provider),
      account: str(p.account),
      local: str(p.local),
      state: state(p.state),
      lastSync: str(p.last_sync),
      lastError: str(p.last_error),
      queued: num(p.queued),
      active: Array.isArray(p.active) ? p.active.slice(0, 3).map(str) : [],
      conflicts: Array.isArray(p.conflicts) ? Math.min(p.conflicts.length, 9999) : 0,
      pendingDeletes: num(p.pending_deletes),
      quotaUsed: num(p.quota_used),
      quotaTotal: num(p.quota_total),
      // Pares sob demanda (campos opcionais; ausentes no espelho).
      onDemand: p.mode === "on-demand",
      cacheUsed: num(p.cache_used),
      cacheLimit: num(p.cache_limit),
      pendingUploads: num(p.pending_uploads),
      // Listagem completa em andamento (-1 = nenhuma).
      listing: typeof p.listing === "number" && isFinite(p.listing) && p.listing >= 0 ? p.listing : -1,
      // Troca de modo em andamento: "mirror", "on-demand" ou "".
      switching: p.switching === "mirror" || p.switching === "on-demand" ? p.switching : ""
    })
  }
  // Contas: só existem a partir do status.json versão 2.
  var accounts = []
  if (doc.accounts && typeof doc.accounts === "object") {
    var accNames = Object.keys(doc.accounts).slice(0, MAX_ACCOUNTS)
    for (var j = 0; j < accNames.length; j++) {
      var a = doc.accounts[accNames[j]] || {}
      var accPairs = []
      for (var k = 0; k < pairs.length; k++)
        if (str(doc.pairs[pairs[k].name] && doc.pairs[pairs[k].name].account) === accNames[j]) accPairs.push(pairs[k].name)
      accounts.push({
        name: str(accNames[j]),
        provider: str(a.provider),
        label: str(a.label),
        expired: a.auth === "expired",
        pairs: accPairs
      })
    }
  }
  return { overall: state(doc.overall), pairs: pairs, accounts: accounts, accountsKnown: !!(doc.accounts && typeof doc.accounts === "object") }
}

// auth.json: progresso do fluxo de login disparado pelo painel ou pela CLI.
function parseAuth(text) {
  var doc
  try { doc = JSON.parse(text) } catch (e) { return null }
  if (!doc || typeof doc !== "object" || FLOW_STATES.indexOf(doc.state) < 0) return null
  var started = new Date(str(doc.started_at))
  return {
    state: doc.state,
    provider: str(doc.provider),
    account: str(doc.account),
    message: str(doc.message),
    pid: typeof doc.pid === "number" && doc.pid > 0 ? Math.floor(doc.pid) : 0,
    startedMs: isNaN(started.getTime()) ? 0 : started.getTime()
  }
}

// Glifos Nerd Font (Material Design).
function glyph(overall, running) {
  if (!running) return "\u{F0164}"          // cloud-off-outline
  switch (overall) {
  case "syncing": return "\u{F04E6}"        // sync
  case "paused": return "\u{F03E4}"         // pause
  case "offline": return "\u{F0164}"
  case "error":
  case "auth_expired":
  case "needs_confirm": return "\u{F0028}"  // alert-circle
  default: return "\u{F0160}"               // cloud-check
  }
}

var MAX_ITEMS = 500
var AVAIL = ["cloud", "offline", "pinned", "syncing", "synced"]

// Saída de `omarchy-drive ls --json` (dado não confiável).
function parseListing(text) {
  var doc
  try { doc = JSON.parse(text) } catch (e) { return null }
  if (!doc || typeof doc !== "object" || !doc.listing || typeof doc.listing !== "object") return null
  var l = doc.listing
  var raw = Array.isArray(l.items) ? l.items.slice(0, MAX_ITEMS) : []
  var items = []
  for (var i = 0; i < raw.length; i++) {
    var it = raw[i]
    if (!it || typeof it !== "object") continue
    var name = str(it.name)
    if (name === "" || name.indexOf("/") >= 0 || name === "." || name === "..") continue
    items.push({
      name: name,
      dir: it.dir === true,
      size: num(it.size),
      state: AVAIL.indexOf(it.state) >= 0 ? it.state : "cloud"
    })
  }
  return {
    pair: str(doc.pair),
    // Espelho: só "synced"/"syncing" e sem ações de cache.
    mirror: doc.mode === "mirror",
    path: str(l.path),
    state: AVAIL.indexOf(l.state) >= 0 ? l.state : "cloud",
    total: Math.max(num(l.total), items.length),
    items: items
  }
}

var MAX_VERSIONS = 100
var VERSION_ID = /^[A-Za-z0-9._=!-]{1,200}$/

// Saída de `omarchy-drive versions --json` (dado não confiável). Versões com
// id fora do formato aceito pela CLI são descartadas: o id volta como
// argumento de `restore`/`save-version`.
function parseVersions(text) {
  var doc
  try { doc = JSON.parse(text) } catch (e) { return null }
  if (!doc || typeof doc !== "object" || !Array.isArray(doc.versions)) return null
  var out = []
  var raw = doc.versions.slice(0, MAX_VERSIONS)
  var current = ""
  for (var i = 0; i < raw.length; i++) {
    var v = raw[i]
    if (!v || typeof v !== "object" || typeof v.id !== "string" || !VERSION_ID.test(v.id)) continue
    var isCurrent = v.current === true && current === ""
    if (isCurrent) current = v.id
    out.push({
      id: v.id,
      modifiedMs: typeof v.modified_ms === "number" && isFinite(v.modified_ms) ? v.modified_ms : 0,
      size: typeof v.size === "number" && isFinite(v.size) && v.size >= 0 ? v.size : -1,
      author: str(v.author),
      current: isCurrent
    })
  }
  return { name: str(doc.name), pending: doc.pending === true, current: current, versions: out }
}

// Saída de `omarchy-drive pair mode ... --dry-run --json`.
function parseEstimate(text) {
  var e
  try { e = JSON.parse(text) } catch (err) { return null }
  if (!e || typeof e !== "object" || (e.to !== "mirror" && e.to !== "on-demand")) return null
  return {
    to: e.to,
    reuseFiles: num(e.reuse_files),
    reuseBytes: num(e.reuse_bytes),
    downloadFiles: num(e.download_files),
    downloadBytes: num(e.download_bytes),
    freeBytes: num(e.free_bytes),
    neededBytes: num(e.needed_bytes),
    fits: e.fits === true
  }
}

// Ícone (Nerd Font) de cada estado de disponibilidade.
function stateGlyph(state, dir) {
  if (state === "syncing") return "\u{F0552}"
  if (state === "synced") return dir ? "\u{F024B}" : "\u{F05E0}"
  if (state === "pinned") return "\u{F0403}"
  if (state === "offline") return "\u{F05E0}"
  return dir ? "\u{F024B}" : "\u{F0163}"
}

// Caminho absoluto dentro da pasta do par.
function joinPath(base, rel) {
  if (!rel) return base
  return base.replace(/\/+$/, "") + "/" + rel
}

// Par padrão de uma conta sem pares: Google em espelho (~/GoogleDrive),
// OneDrive sob demanda (~/OneDrive). Nome e pasta ganham o nome da conta se
// já estiverem em uso por outro par.
function defaultPair(acc, pairs, mode) {
  var gd = acc.provider === "gdrive"
  // Modo escolhido no painel; sem escolha, Google em espelho e OneDrive sob demanda.
  var onDemand = mode === "on-demand" || (mode !== "mirror" && !gd)
  var name = gd ? "drive" : "onedrive"
  var dir = gd ? "GoogleDrive" : "OneDrive"
  var nameUsed = false, dirUsed = false
  for (var i = 0; i < pairs.length; i++) {
    if (pairs[i].name === name) nameUsed = true
    var l = pairs[i].local
    if (l === "~/" + dir || l.slice(-(dir.length + 1)) === "/" + dir) dirUsed = true
  }
  if (nameUsed) name = name + "-" + acc.name
  if (dirUsed) dir = dir + "-" + acc.name
  var args = ["pair", "add", name, "--account", acc.name, "--local", "~/" + dir]
  if (onDemand) args.push("--on-demand")
  return { args: args, local: "~/" + dir, onDemand: onDemand }
}

function humanBytes(bytes, formatNumber) {
  var units = ["B", "KB", "MB", "GB", "TB"]
  var v = bytes, i = 0
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i++ }
  return formatNumber(v, i === 0 ? 0 : 1) + " " + units[i]
}
