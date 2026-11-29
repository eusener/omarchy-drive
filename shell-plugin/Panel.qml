import QtQuick
import QtQuick.Controls
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

// Widget da barra do omarchy-drive. Só lê $XDG_RUNTIME_DIR/omarchy-drive/status.json
// e auth.json (escritos pelo daemon e pela CLI) e chama a CLI local; não acessa a rede.
Panel {
  id: root
  moduleName: "omarchy-drive.status"
  ipcTarget: "omarchy-drive.status"

  readonly property string runtimeDir: Quickshell.env("XDG_RUNTIME_DIR") + "/omarchy-drive"
  readonly property string statusPath: runtimeDir + "/status.json"
  readonly property string authPath: runtimeDir + "/auth.json"
  readonly property string cli: Quickshell.env("HOME") + "/.local/bin/omarchy-drive"

  property bool running: false
  property string overall: "idle"
  property var pairs: []
  property var accounts: []
  // Daemons antigos (status.json v1) não informam as contas.
  property bool accountsKnown: false
  // Fluxo de login (auth.json) e se o processo dele ainda existe.
  property var auth: null
  property bool authAlive: false
  property real nowMs: Date.now()
  // Conta aguardando confirmação para desconectar.
  property string confirmRemove: ""
  // Par com a área "Configurar" aberta.
  property string expanded: ""
  // Mensagens por par (ex.: troca de modo recusada).
  property var messages: ({})
  // Tela atual: "pairs" ou "files" (navegador do par sob demanda `browsePair`).
  property string view: "pairs"
  property var browsePair: null
  // Traduções acessíveis aos componentes (PairCard, FileBrowser...).
  readonly property var tr: strings

  readonly property color foreground: bar ? bar.foreground : Commons.Color.foreground
  readonly property color urgent: bar ? bar.urgent : Commons.Color.urgent
  readonly property color dim: Qt.darker(foreground, 1.55)
  readonly property string fontFamily: bar ? bar.fontFamily : Style.font.family
  readonly property bool allPaused: running && pairs.length > 0 && overall === "paused"
  readonly property bool authorizing: auth !== null && auth.state === "authorizing" && authAlive
  // Resultado recente (10 min) de um fluxo que terminou ou cujo processo morreu.
  readonly property bool authNotice: auth !== null && !authorizing && nowMs - auth.startedMs < 600000

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  function stateText(s) {
    return running ? strings.t("state." + s) : strings.t("state.stopped")
  }

  function reload() {
    var parsed = Model.parse(statusFile.text())
    running = parsed !== null
    overall = parsed ? parsed.overall : "idle"
    pairs = parsed ? parsed.pairs : []
    accounts = parsed ? parsed.accounts : []
    accountsKnown = parsed ? parsed.accountsKnown : false
  }

  function reloadAuth() {
    auth = Model.parseAuth(authFile.text())
    nowMs = Date.now()
  }

  function authNoticeText() {
    if (!auth) return ""
    if (auth.state === "done") return auth.message
    if (auth.state === "failed") return strings.t("authFailed").arg(auth.message)
    // Cancelado, ou o processo do login morreu sem concluir.
    return strings.t("authCancelled")
  }

  function run(args) {
    // Registrado no log do shell: ajuda a diagnosticar ações do painel.
    console.log("omarchy-drive: " + args.join(" "))
    Quickshell.execDetached([root.cli].concat(args))
  }

  function syncAll() { run(["sync"]) }
  function togglePause() { run([allPaused ? "resume" : "pause"]) }
  function openFirst() { if (pairs.length > 0) run(["open", pairs[0].name]) }
  function confirmHeld() {
    for (var i = 0; i < pairs.length; i++)
      if (pairs[i].pendingDeletes > 0) run(["confirm", pairs[i].name])
  }

  function connect(provider) { if (!authorizing) run(["account", "connect", "--provider", provider]) }
  function reauth(name) { if (!authorizing) run(["account", "reauth", name]) }
  function disconnect(name) {
    confirmRemove = ""
    run(["account", "remove", name, "--with-pairs"])
  }
  function accountLabel(name) {
    for (var i = 0; i < accounts.length; i++)
      if (accounts[i].name === name) return accounts[i].label !== "" ? accounts[i].label : name
    return name
  }
  function openFiles(pair) { browsePair = pair; view = "files" }
  function closeFiles() { view = "pairs"; browsePair = null }

  function relativeTime(iso) {
    if (!iso) return ""
    var d = new Date(iso)
    if (isNaN(d.getTime())) return ""
    return d.toLocaleTimeString(Qt.locale(Commons.I18n.formatLocale), Locale.ShortFormat)
  }

  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  FileView {
    id: statusFile
    path: root.statusPath
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: root.reload()
    onLoadFailed: root.reload()
  }

  FileView {
    id: authFile
    path: root.authPath
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: root.reloadAuth()
    onLoadFailed: root.reloadAuth()
  }

  // O processo do login existe enquanto /proc/<pid> existir.
  FileView {
    id: authProc
    path: root.auth && root.auth.state === "authorizing" && root.auth.pid > 0 ? "/proc/" + root.auth.pid + "/cmdline" : ""
    printErrors: false
    onLoaded: root.authAlive = true
    onLoadFailed: root.authAlive = false
  }

  // O daemon troca os arquivos por rename atômico; a releitura periódica cobre
  // reinícios do daemon e casos em que o inotify perde o arquivo.
  Timer {
    interval: root.overall === "syncing" || root.authorizing ? 1000 : 5000
    running: true
    repeat: true
    onTriggered: {
      statusFile.reload()
      authFile.reload()
      if (authProc.path !== "") authProc.reload()
      root.nowMs = Date.now()
    }
  }

  BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: Model.glyph(root.overall, root.running)
    foreground: root.running && root.overall !== "paused" ? root.barForeground : Qt.darker(root.barForeground, 1.55)
    onPressed: function(buttonCode) {
      if (buttonCode === Qt.RightButton) root.syncAll()
      else if (buttonCode === Qt.MiddleButton) root.togglePause()
      else root.toggle()
    }
  }

  KeyboardPanel {
    id: panel
    anchorItem: button
    owner: root
    bar: root.bar
    open: root.opened
    focusTarget: panel.loadedContent
    contentWidth: panel.fittedContentWidth(Style.space(380))
    contentHeight: panel.fittedContentHeight(panel.loadedContentHeight, Style.space(640))

    content: PanelKeyCatcher {
      implicitHeight: column.implicitHeight
      anchors.fill: parent
      onCloseRequested: root.close()
      onTabRequested: function(direction) { root.switchPanel(direction) }
      onTextKey: function(t) {
        var k = t.toLowerCase()
        if (k === "s") root.syncAll()
        else if (k === "p") root.togglePause()
        else if (k === "o") root.openFirst()
        else if (k === "c") root.confirmHeld()
      }

      Flickable {
        anchors.fill: parent
        contentWidth: width
        contentHeight: column.implicitHeight
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        interactive: contentHeight > height
        ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }

        Column {
          id: column
          width: parent.width
          spacing: Style.space(12)

          PanelHero {
            width: parent.width
            title: strings.t("title")
            meta: root.stateText(root.overall)
            foreground: root.foreground
            fontFamily: root.fontFamily
            iconOpacity: root.running ? 1.0 : 0.5
            iconComponent: Component {
              Text {
                textFormat: Text.PlainText
                text: Model.glyph(root.overall, root.running)
                color: root.foreground
                font.family: root.fontFamily
                font.pixelSize: Style.font.display
              }
            }
            trailingControl: Component {
              Row {
                visible: root.running && root.pairs.length > 0
                spacing: Style.space(4)
                PanelActionButton {
                  iconText: "\u{F04E6}"
                  tooltipText: strings.t("syncNow")
                  foreground: root.foreground
                  fontFamily: root.fontFamily
                  onClicked: root.syncAll()
                }
                PanelActionButton {
                  iconText: root.allPaused ? "\u{F040A}" : "\u{F03E4}"
                  tooltipText: root.allPaused ? strings.t("resume") : strings.t("pause")
                  foreground: root.foreground
                  fontFamily: root.fontFamily
                  onClicked: root.togglePause()
                }
              }
            }
          }

          PlainLabel {
            visible: root.view === "pairs" && (!root.running || root.pairs.length === 0)
            text: root.running ? strings.t("noPairs") : strings.t("stoppedHint")
            color: root.dim
          }

          Repeater {
            model: root.view === "pairs" ? root.pairs : []
            PairCard {
              required property var modelData
              ctx: root
              pair: modelData
              width: column.width
            }
          }

          // ---- Arquivos (navegador do par sob demanda) -------------------
          FileBrowser {
            visible: root.view === "files"
            width: column.width
            ctx: root
            pair: root.view === "files" ? root.browsePair : null
          }

          // ---- Contas ---------------------------------------------------
          PanelSeparator { visible: root.view === "pairs"; foreground: root.foreground }
          PanelSectionHeader {
            visible: root.view === "pairs"
            text: strings.t("accounts")
            foreground: root.foreground
            fontFamily: root.fontFamily
          }

          PlainLabel {
            visible: root.view === "pairs" && root.running && root.accountsKnown && root.accounts.length === 0
            text: strings.t("noAccounts")
            color: root.dim
          }

          Repeater {
            model: root.running && root.view === "pairs" ? root.accounts : []
            AccountRow {
              required property var modelData
              ctx: root
              account: modelData
              width: column.width
            }
          }

          // Progresso do login.
          Row {
            visible: root.authorizing && root.view === "pairs"
            width: parent.width
            spacing: Style.space(8)
            PlainLabel {
              width: parent.width - cancelAuth.width - Style.space(8)
              text: strings.t("authWaiting")
              color: root.foreground
            }
            Button {
              id: cancelAuth
              text: strings.t("authCancel")
              foreground: root.foreground
              bordered: true
              horizontalPadding: 8
              verticalPadding: 3
              fontSize: Style.font.bodySmall
              onClicked: root.run(["account", "cancel"])
            }
          }
          PlainLabel {
            visible: root.authNotice
            text: root.authNoticeText()
            color: root.auth && root.auth.state === "done" ? root.foreground : root.urgent
          }

          Flow {
            visible: root.view === "pairs"
            width: parent.width
            spacing: Style.space(6)
            Button {
              text: strings.t("connectGoogle")
              iconText: "\u{F02B6}"
              enabled: !root.authorizing
              foreground: root.foreground
              bordered: true
              horizontalPadding: 8
              verticalPadding: 4
              iconSize: Style.font.bodySmall
              fontSize: Style.font.bodySmall
              onClicked: root.connect("gdrive")
            }
            Button {
              text: strings.t("connectMicrosoft")
              iconText: "\u{F03CA}"
              enabled: !root.authorizing
              foreground: root.foreground
              bordered: true
              horizontalPadding: 8
              verticalPadding: 4
              iconSize: Style.font.bodySmall
              fontSize: Style.font.bodySmall
              onClicked: root.connect("onedrive")
            }
          }
        }
      }
    }
  }

  // Todo texto dinâmico é PlainText: nomes de arquivo, e-mails e erros vêm de fora.
  component PlainLabel: Text {
    width: parent ? parent.width : implicitWidth
    textFormat: Text.PlainText
    wrapMode: Text.WordWrap
    font.family: root.fontFamily
    font.pixelSize: Style.font.bodySmall
  }
}
