import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

// Navegador de arquivos de um par, dentro do painel: estado de cada item, as
// ações "Sempre manter offline" e "Liberar espaço" (só sob demanda) e, por
// arquivo, o menu "⋯" com versões e link. Lê a pasta com `omarchy-drive ls
// --json` e as versões com `versions --json` (saídas validadas no Model.js).
Column {
  id: browser
  required property var ctx
  // Par e caminho relativo abertos.
  property var pair: null
  property string rel: ""
  property var listing: null
  property string error: ""
  readonly property bool mirror: listing !== null && listing.mirror

  // Menu "⋯" aberto (nome do arquivo), mensagem na linha e versões listadas.
  property string expanded: ""
  property string rowMsg: ""
  property bool rowErr: false
  property string rowLink: ""
  property var versions: null
  property string confirming: ""

  width: parent ? parent.width : implicitWidth
  spacing: Style.space(8)

  function absPath(r) { return Model.joinPath(pair ? pair.local : "", r) }
  function child(name) { return rel === "" ? name : rel + "/" + name }

  function refresh() {
    if (!pair) return
    error = ""
    if (!listCall.start([ctx.cli, "ls", absPath(rel), "--json", "--limit", "500"])) refreshAgain.restart()
  }

  function open(r) { rel = r; listing = null; collapse(); refresh() }

  function collapse() {
    expanded = ""; rowMsg = ""; rowErr = false; rowLink = ""; versions = null; confirming = ""
  }

  function toggle(name) {
    var same = expanded === name
    collapse()
    if (!same) expanded = name
  }

  // Operações da linha aberta. `--` antes dos posicionais: um id de versão
  // nunca vira opção da CLI.
  function rowRun(kind, args) {
    rowMsg = ""; rowErr = false; rowLink = ""
    rowCall.kind = kind
    rowCall.start([ctx.cli].concat(args))
  }
  function loadVersions() {
    confirming = ""
    rowRun("versions", ["versions", "--json", "--", absPath(child(expanded))])
  }
  function copyLink() { rowRun("copy", ["link", "--copy", "--", absPath(child(expanded))]) }
  function openLink() { rowRun("open", ["link", "--open", "--", absPath(child(expanded))]) }
  function restore(id) {
    var cur = versions ? versions.current : ""
    var args = ["restore"]
    if (cur !== "") args = args.concat(["--expect-current", cur])
    rowRun("restore", args.concat(["--", absPath(child(expanded)), id]))
  }
  function saveCopy(id) { rowRun("save", ["save-version", "--", absPath(child(expanded)), id]) }

  function errText(err) { return err.trim().replace(/^Error: /, "").slice(0, 300) }

  // Ação por item e releitura (o estado de quem estava baixando muda logo).
  function act(action, name) {
    actionCall.start([ctx.cli, action, absPath(child(name))])
  }

  onPairChanged: { rel = ""; listing = null; refresh() }

  CliCall {
    id: listCall
    onFinished: function(out, err, code) {
      if (code !== 0) { browser.error = err.trim().replace(/^Error: /, ""); return }
      var l = Model.parseListing(out)
      if (!l) { browser.error = browser.ctx.tr.t("filesUnreadable"); return }
      browser.listing = l
    }
  }
  CliCall {
    id: actionCall
    onFinished: function(out, err, code) {
      if (code !== 0) browser.error = err.trim().replace(/^Error: /, "")
      browser.refresh()
      refreshAgain.restart()
    }
  }
  CliCall {
    id: rowCall
    property string kind: ""
    onFinished: function(out, err, code) {
      var tr = browser.ctx.tr
      if (kind === "copy" && code === 3) {
        // Sem área de transferência: o link fica na linha para cópia manual.
        var link = out.trim()
        browser.rowLink = /^https:\/\/\S{1,2000}$/.test(link) ? link : ""
        browser.rowMsg = tr.t("linkNotCopied")
        browser.rowErr = true
        return
      }
      if (code !== 0) { browser.rowMsg = browser.errText(err); browser.rowErr = true; return }
      if (kind === "versions") {
        var v = Model.parseVersions(out)
        if (!v) { browser.rowMsg = tr.t("versionsUnreadable"); browser.rowErr = true; return }
        browser.versions = v
      } else if (kind === "copy") {
        browser.rowMsg = tr.t("linkCopied")
      } else if (kind === "restore") {
        Qt.callLater(browser.loadVersions)
        browser.rowMsg = tr.t("restored")
        refreshAgain.restart()
      } else if (kind === "save") {
        var m = out.trim().match(/ em (\/.*)$/)
        browser.rowMsg = tr.t("versionSaved").arg(m ? m[1].slice(0, 300) : "")
      }
    }
  }
  // Downloads de "manter offline" terminam depois: relê mais uma vez.
  Timer { id: refreshAgain; interval: 2500; onTriggered: browser.refresh() }

  // Cabeçalho: voltar e caminho clicável.
  Row {
    width: parent.width
    spacing: Style.space(6)
    PanelActionButton {
      id: backButton
      iconText: "\u{F004D}"
      tooltipText: browser.ctx.tr.t("back")
      foreground: browser.ctx.foreground
      fontFamily: browser.ctx.fontFamily
      onClicked: {
        if (browser.rel === "") browser.ctx.closeFiles()
        else browser.open(browser.rel.split("/").slice(0, -1).join("/"))
      }
    }
    Flow {
      width: parent.width - backButton.width - Style.space(6)
      spacing: Style.space(2)
      anchors.verticalCenter: parent.verticalCenter
      Repeater {
        model: {
          var segs = browser.rel === "" ? [] : browser.rel.split("/")
          var out = [{ label: browser.pair ? browser.pair.name : "", rel: "" }]
          for (var i = 0; i < segs.length; i++)
            out.push({ label: segs[i], rel: segs.slice(0, i + 1).join("/") })
          return out
        }
        Text {
          required property var modelData
          required property int index
          text: (index > 0 ? "/ " : "") + modelData.label
          textFormat: Text.PlainText
          color: crumbArea.containsMouse ? Commons.Color.accent : browser.ctx.foreground
          font.family: browser.ctx.fontFamily
          font.pixelSize: Style.font.bodySmall
          font.bold: modelData.rel === browser.rel
          MouseArea {
            id: crumbArea
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: browser.open(parent.modelData.rel)
          }
        }
      }
    }
  }

  PanelLabel {
    ctx: browser.ctx
    visible: browser.listing === null && browser.error === ""
    text: browser.ctx.tr.t("loading")
    color: browser.ctx.dim
  }
  PanelLabel {
    ctx: browser.ctx
    visible: browser.error !== ""
    text: browser.error
    color: browser.ctx.urgent
  }
  PanelLabel {
    ctx: browser.ctx
    visible: browser.listing !== null && browser.listing.items.length === 0
    text: browser.ctx.tr.t("emptyFolder")
    color: browser.ctx.dim
  }

  // Itens.
  Repeater {
    model: browser.listing ? browser.listing.items : []
    Column {
      id: row
      required property var modelData
      width: browser.width
      spacing: Style.space(4)
      readonly property bool pinned: modelData.state === "pinned"
      readonly property bool syncing: modelData.state === "syncing"
      readonly property bool open: browser.expanded === modelData.name && !modelData.dir

    Row {
      width: row.width
      spacing: Style.space(8)

      Text {
        id: glyph
        width: Style.space(16)
        text: Model.stateGlyph(row.modelData.state, row.modelData.dir)
        color: row.pinned || row.modelData.state === "offline" ? Commons.Color.accent : browser.ctx.foreground
        font.family: browser.ctx.fontFamily
        font.pixelSize: Style.font.body
        anchors.verticalCenter: parent.verticalCenter
      }
      Column {
        width: parent.width - glyph.width - actions.width - Style.space(16)
        anchors.verticalCenter: parent.verticalCenter
        Text {
          width: parent.width
          text: row.modelData.name + (row.modelData.dir ? "/" : "")
          textFormat: Text.PlainText
          elide: Text.ElideMiddle
          color: nameArea.containsMouse ? Commons.Color.accent : browser.ctx.foreground
          font.family: browser.ctx.fontFamily
          font.pixelSize: Style.font.bodySmall
          MouseArea {
            id: nameArea
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: {
              if (row.modelData.dir) browser.open(browser.child(row.modelData.name))
              else Quickshell.execDetached(["xdg-open", browser.absPath(browser.child(row.modelData.name))])
            }
          }
        }
        Text {
          width: parent.width
          text: browser.ctx.tr.t("avail." + row.modelData.state)
            + (row.modelData.dir ? "" : "  ·  " + Model.humanBytes(row.modelData.size, Commons.I18n.formatNumber))
          color: browser.ctx.dim
          font.family: browser.ctx.fontFamily
          font.pixelSize: Style.font.caption
        }
      }
      Row {
        id: actions
        spacing: Style.space(2)
        anchors.verticalCenter: parent.verticalCenter
        PanelActionButton {
          visible: !browser.mirror && !row.pinned && !row.syncing
          iconText: "\u{F0403}"
          tooltipText: browser.ctx.tr.t("keepOffline")
          foreground: browser.ctx.foreground
          fontFamily: browser.ctx.fontFamily
          onClicked: browser.act("pin", row.modelData.name)
        }
        PanelActionButton {
          visible: !browser.mirror && (row.pinned || row.modelData.state === "offline" || (row.modelData.dir && !row.syncing))
          iconText: "\u{F0163}"
          tooltipText: browser.ctx.tr.t("freeUp")
          foreground: browser.ctx.foreground
          fontFamily: browser.ctx.fontFamily
          onClicked: browser.act("free", row.modelData.name)
        }
        PanelActionButton {
          visible: !row.modelData.dir
          iconText: "\u{F01D8}"
          tooltipText: browser.ctx.tr.t("moreActions")
          foreground: row.open ? Commons.Color.accent : browser.ctx.foreground
          fontFamily: browser.ctx.fontFamily
          onClicked: browser.toggle(row.modelData.name)
        }
      }
    }

    // Menu "⋯": versões e link, com o resultado na própria linha.
    Column {
      id: menu
      visible: row.open
      width: row.width
      leftPadding: Style.space(24)
      spacing: Style.space(4)
      readonly property real inner: width - leftPadding

      Row {
        spacing: Style.space(6)
        Repeater {
          model: [
            { key: "versions", act: function() { browser.loadVersions() } },
            { key: "copyLink", act: function() { browser.copyLink() } },
            { key: "openInBrowser", act: function() { browser.openLink() } }
          ]
          Button {
            required property var modelData
            text: browser.ctx.tr.t(modelData.key)
            enabled: !rowCall.busy
            foreground: browser.ctx.foreground
            bordered: true
            horizontalPadding: 8
            verticalPadding: 3
            fontSize: Style.font.bodySmall
            onClicked: modelData.act()
          }
        }
      }
      PanelLabel {
        ctx: browser.ctx
        visible: rowCall.busy
        width: menu.inner
        text: browser.ctx.tr.t("waitingPair")
        color: browser.ctx.dim
      }
      PanelLabel {
        ctx: browser.ctx
        visible: !rowCall.busy && browser.rowMsg !== ""
        width: menu.inner
        text: browser.rowMsg
        color: browser.rowErr ? browser.ctx.urgent : browser.ctx.foreground
      }
      TextEdit {
        visible: browser.rowLink !== ""
        width: menu.inner
        text: browser.rowLink
        textFormat: TextEdit.PlainText
        readOnly: true
        selectByMouse: true
        wrapMode: TextEdit.WrapAnywhere
        color: browser.ctx.foreground
        selectionColor: Commons.Color.accent
        font.family: browser.ctx.fontFamily
        font.pixelSize: Style.font.caption
      }
      PanelLabel {
        ctx: browser.ctx
        visible: browser.versions !== null && browser.versions.pending
        width: menu.inner
        text: browser.ctx.tr.t("pendingEdit")
        color: browser.ctx.dim
      }
      PanelLabel {
        ctx: browser.ctx
        visible: browser.versions !== null && browser.versions.versions.length <= 1
        width: menu.inner
        text: browser.ctx.tr.t("noOlderVersions")
        color: browser.ctx.dim
      }

      // Lista de versões (a atual primeiro).
      Repeater {
        model: browser.versions ? browser.versions.versions : []
        Column {
          id: ver
          required property var modelData
          width: menu.inner
          spacing: Style.space(2)
          Row {
            width: parent.width
            spacing: Style.space(6)
            Text {
              id: verText
              width: parent.width - (verActions.visible ? verActions.width + Style.space(6) : 0)
              anchors.verticalCenter: parent.verticalCenter
              text: (ver.modelData.modifiedMs > 0 ? Qt.formatDateTime(new Date(ver.modelData.modifiedMs), "yyyy-MM-dd HH:mm") : "?")
                + (ver.modelData.size >= 0 ? "  ·  " + Model.humanBytes(ver.modelData.size, Commons.I18n.formatNumber) : "")
                + (ver.modelData.author !== "" ? "  ·  " + ver.modelData.author : "")
                + (ver.modelData.current ? "  ·  " + browser.ctx.tr.t("versionCurrent") : "")
              textFormat: Text.PlainText
              elide: Text.ElideRight
              color: ver.modelData.current ? Commons.Color.accent : browser.ctx.foreground
              font.family: browser.ctx.fontFamily
              font.pixelSize: Style.font.caption
            }
            Row {
              id: verActions
              visible: !ver.modelData.current
              spacing: Style.space(4)
              anchors.verticalCenter: parent.verticalCenter
              Button {
                text: browser.ctx.tr.t("restore")
                enabled: !rowCall.busy
                foreground: browser.ctx.foreground
                horizontalPadding: 6
                verticalPadding: 2
                fontSize: Style.font.caption
                onClicked: browser.confirming = ver.modelData.id
              }
              Button {
                text: browser.ctx.tr.t("saveCopy")
                enabled: !rowCall.busy
                foreground: browser.ctx.foreground
                horizontalPadding: 6
                verticalPadding: 2
                fontSize: Style.font.caption
                onClicked: browser.saveCopy(ver.modelData.id)
              }
            }
          }
          // Confirmação inline da restauração.
          Row {
            visible: browser.confirming === ver.modelData.id
            spacing: Style.space(6)
            PanelLabel {
              ctx: browser.ctx
              text: browser.ctx.tr.t("confirmRestore")
              anchors.verticalCenter: parent.verticalCenter
            }
            Button {
              text: browser.ctx.tr.t("restore")
              enabled: !rowCall.busy
              foreground: browser.ctx.foreground
              bordered: true
              horizontalPadding: 6
              verticalPadding: 2
              fontSize: Style.font.caption
              onClicked: { browser.confirming = ""; browser.restore(ver.modelData.id) }
            }
            Button {
              text: browser.ctx.tr.t("cancel")
              foreground: browser.ctx.foreground
              horizontalPadding: 6
              verticalPadding: 2
              fontSize: Style.font.caption
              onClicked: browser.confirming = ""
            }
          }
        }
      }
    }
    }
  }

  PanelLabel {
    ctx: browser.ctx
    visible: browser.listing !== null && browser.listing.total > browser.listing.items.length
    text: browser.listing
      ? browser.ctx.tr.t("moreItems").arg(Commons.I18n.formatNumber(browser.listing.total - browser.listing.items.length))
      : ""
    color: browser.ctx.dim
  }
}
