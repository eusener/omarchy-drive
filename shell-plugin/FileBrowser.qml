import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

// Navegador de arquivos de um par sob demanda, dentro do painel: estado de
// cada item e as ações "Sempre manter offline" e "Liberar espaço". Lê a pasta
// com `omarchy-drive ls --json` (saída validada no Model.js).
Column {
  id: browser
  required property var ctx
  // Par e caminho relativo abertos.
  property var pair: null
  property string rel: ""
  property var listing: null
  property string error: ""

  width: parent ? parent.width : implicitWidth
  spacing: Style.space(8)

  function absPath(r) { return Model.joinPath(pair ? pair.local : "", r) }
  function child(name) { return rel === "" ? name : rel + "/" + name }

  function refresh() {
    if (!pair) return
    error = ""
    if (!listCall.start([ctx.cli, "ls", absPath(rel), "--json", "--limit", "500"])) refreshAgain.restart()
  }

  function open(r) { rel = r; listing = null; refresh() }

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
    Row {
      id: row
      required property var modelData
      width: browser.width
      spacing: Style.space(8)
      readonly property bool pinned: modelData.state === "pinned"
      readonly property bool syncing: modelData.state === "syncing"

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
          visible: !row.pinned && !row.syncing
          iconText: "\u{F0403}"
          tooltipText: browser.ctx.tr.t("keepOffline")
          foreground: browser.ctx.foreground
          fontFamily: browser.ctx.fontFamily
          onClicked: browser.act("pin", row.modelData.name)
        }
        PanelActionButton {
          visible: row.pinned || row.modelData.state === "offline" || (row.modelData.dir && !row.syncing)
          iconText: "\u{F0163}"
          tooltipText: browser.ctx.tr.t("freeUp")
          foreground: browser.ctx.foreground
          fontFamily: browser.ctx.fontFamily
          onClicked: browser.act("free", row.modelData.name)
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
