import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

// Cartão de um par: nome, conta, modo, estado, uso do cache e ações.
Column {
  id: card
  required property var ctx
  required property var pair
  readonly property bool onDemand: pair.onDemand
  readonly property bool paused: pair.state === "paused"
  readonly property bool expanded: ctx.expanded === pair.name
  readonly property real cacheRatio: pair.cacheLimit > 0 ? Math.min(1, pair.cacheUsed / pair.cacheLimit) : 0

  width: parent ? parent.width : implicitWidth
  spacing: Style.space(6)

  PanelSeparator { foreground: card.ctx.foreground }

  // Nome, provedor e estado.
  Row {
    width: parent.width
    spacing: Style.space(8)
    Text {
      id: providerIcon
      text: card.pair.provider === "gdrive" ? "\u{F02B6}" : "\u{F03CA}"
      color: card.ctx.foreground
      font.family: card.ctx.fontFamily
      font.pixelSize: Style.font.body
      anchors.verticalCenter: parent.verticalCenter
    }
    Text {
      width: parent.width - providerIcon.width - stateChip.width - Style.space(16)
      text: card.pair.name
      textFormat: Text.PlainText
      elide: Text.ElideRight
      color: card.ctx.foreground
      font.family: card.ctx.fontFamily
      font.pixelSize: Style.font.body
      font.bold: true
      anchors.verticalCenter: parent.verticalCenter
    }
    Rectangle {
      id: stateChip
      height: chipText.implicitHeight + Style.space(4)
      width: chipText.implicitWidth + Style.space(12)
      radius: height / 2
      color: "transparent"
      border.width: 1
      border.color: card.pair.state === "error" || card.pair.state === "auth_expired" || card.pair.pendingDeletes > 0
        ? card.ctx.urgent : card.ctx.dim
      anchors.verticalCenter: parent.verticalCenter
      Text {
        id: chipText
        anchors.centerIn: parent
        text: card.pair.switching !== "" ? card.ctx.tr.t("switching") : card.ctx.stateText(card.pair.state)
        color: parent.border.color === card.ctx.urgent ? card.ctx.urgent : card.ctx.foreground
        font.family: card.ctx.fontFamily
        font.pixelSize: Style.font.caption
      }
    }
  }

  // Conta e modo.
  PanelLabel {
    ctx: card.ctx
    text: card.ctx.accountLabel(card.pair.account) + "  ·  "
      + (card.onDemand ? card.ctx.tr.t("modeOnDemand") : card.ctx.tr.t("modeMirror"))
    color: card.ctx.dim
  }
  PanelLabel { ctx: card.ctx; text: card.pair.local; color: card.ctx.dim }

  // Uso do cache (sob demanda).
  Column {
    visible: card.onDemand
    width: parent.width
    spacing: Style.space(3)
    Rectangle {
      width: parent.width
      height: Style.space(6)
      radius: height / 2
      color: Qt.rgba(card.ctx.foreground.r, card.ctx.foreground.g, card.ctx.foreground.b, 0.15)
      Rectangle {
        width: Math.max(card.cacheRatio > 0 ? height : 0, parent.width * card.cacheRatio)
        height: parent.height
        radius: height / 2
        color: card.cacheRatio > 0.95 ? card.ctx.urgent : Commons.Color.accent
      }
    }
    PanelLabel {
      ctx: card.ctx
      text: card.ctx.tr.t("cacheUsage")
        .arg(Model.humanBytes(card.pair.cacheUsed, Commons.I18n.formatNumber))
        .arg(Model.humanBytes(card.pair.cacheLimit, Commons.I18n.formatNumber))
      color: card.ctx.dim
    }
  }

  // Situação atual.
  PanelLabel {
    ctx: card.ctx
    visible: card.pair.lastSync !== "" && card.pair.listing < 0
    text: card.ctx.tr.t("lastSync").arg(card.ctx.relativeTime(card.pair.lastSync))
    color: card.ctx.dim
  }
  PanelLabel {
    ctx: card.ctx
    visible: card.pair.listing >= 0
    text: card.ctx.tr.t("listing").arg(Commons.I18n.formatNumber(card.pair.listing))
    color: card.ctx.foreground
  }
  PanelLabel {
    ctx: card.ctx
    visible: card.pair.queued > 0 || card.pair.active.length > 0
    text: (card.pair.queued > 0
        ? card.ctx.tr.tn("queued", card.pair.queued).arg(Commons.I18n.formatNumber(card.pair.queued)) : "")
      + (card.pair.active.length > 0 ? (card.pair.queued > 0 ? "  ·  " : "") + card.pair.active.join(", ") : "")
    color: card.ctx.foreground
  }
  PanelLabel {
    ctx: card.ctx
    visible: card.onDemand && card.pair.pendingUploads > 0
    text: card.ctx.tr.tn("pendingUploads", card.pair.pendingUploads).arg(Commons.I18n.formatNumber(card.pair.pendingUploads))
    color: card.ctx.foreground
  }
  PanelLabel {
    ctx: card.ctx
    visible: !card.onDemand && card.pair.quotaTotal > 0
    text: card.ctx.tr.t("storage")
      .arg(Model.humanBytes(card.pair.quotaUsed, Commons.I18n.formatNumber))
      .arg(Model.humanBytes(card.pair.quotaTotal, Commons.I18n.formatNumber))
    color: card.ctx.dim
  }
  PanelLabel {
    ctx: card.ctx
    visible: card.pair.pendingDeletes > 0
    text: card.ctx.tr.tn("heldDeletes", card.pair.pendingDeletes).arg(Commons.I18n.formatNumber(card.pair.pendingDeletes))
    color: card.ctx.urgent
  }
  PanelLabel {
    ctx: card.ctx
    visible: card.pair.conflicts > 0
    text: card.ctx.tr.tn("conflicts", card.pair.conflicts).arg(Commons.I18n.formatNumber(card.pair.conflicts))
    color: card.ctx.urgent
  }
  PanelLabel {
    ctx: card.ctx
    visible: card.pair.lastError !== "" && card.pair.state !== "auth_expired"
      && (card.pair.state === "error" || card.pair.state === "offline")
    text: card.pair.lastError
    color: card.ctx.urgent
  }
  PanelLabel {
    ctx: card.ctx
    visible: (card.ctx.messages[card.pair.name] || "") !== ""
    text: card.ctx.messages[card.pair.name] || ""
    color: card.ctx.urgent
  }

  // Ações.
  Row {
    spacing: Style.space(4)
    PanelActionButton {
      iconText: "\u{F0770}"
      tooltipText: card.ctx.tr.t("openFolder")
      foreground: card.ctx.foreground
      fontFamily: card.ctx.fontFamily
      onClicked: card.ctx.run(["open", card.pair.name])
    }
    PanelActionButton {
      visible: card.onDemand
      iconText: "\u{F0C7E}"
      tooltipText: card.ctx.tr.t("files")
      foreground: card.ctx.foreground
      fontFamily: card.ctx.fontFamily
      onClicked: card.ctx.openFiles(card.pair, "")
    }
    PanelActionButton {
      iconText: card.paused ? "\u{F040A}" : "\u{F03E4}"
      tooltipText: card.paused ? card.ctx.tr.t("resume") : card.ctx.tr.t("pause")
      foreground: card.ctx.foreground
      fontFamily: card.ctx.fontFamily
      onClicked: card.ctx.run([card.paused ? "resume" : "pause", card.pair.name])
    }
    PanelActionButton {
      iconText: "\u{F0493}"
      tooltipText: card.ctx.tr.t("configure")
      foreground: card.expanded ? Commons.Color.accent : card.ctx.foreground
      fontFamily: card.ctx.fontFamily
      onClicked: card.ctx.expanded = card.expanded ? "" : card.pair.name
    }
  }

  PairSettings {
    visible: card.expanded
    ctx: card.ctx
    pair: card.pair
  }
}
