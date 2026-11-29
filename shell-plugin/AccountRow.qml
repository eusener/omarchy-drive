import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

// Uma conta: e-mail e provedor, reautorizar, adicionar pasta (escolhendo o
// modo) e desconectar, com confirmações inline.
Column {
  id: row
  required property var ctx
  required property var account
  property bool adding: false
  property string addMode: "on-demand"
  readonly property var plan: Model.defaultPair(account, ctx.pairs, addMode)

  width: parent ? parent.width : implicitWidth
  spacing: Style.space(6)

  Row {
    width: parent.width
    spacing: Style.space(6)
    Text {
      id: icon
      text: row.account.provider === "gdrive" ? "\u{F02B6}" : "\u{F03CA}"
      color: row.ctx.foreground
      font.family: row.ctx.fontFamily
      font.pixelSize: Style.font.body
      anchors.verticalCenter: parent.verticalCenter
    }
    PanelLabel {
      ctx: row.ctx
      width: parent.width - icon.width - addButton.width - removeButton.width - Style.space(18)
      text: (row.account.label !== "" ? row.account.label : row.account.name)
        + (row.account.expired ? "  ·  " + row.ctx.tr.t("accountExpired") : "")
      color: row.account.expired ? row.ctx.urgent : row.ctx.foreground
      anchors.verticalCenter: parent.verticalCenter
    }
    PanelActionButton {
      id: addButton
      iconText: "\u{F0257}"
      tooltipText: row.ctx.tr.t("addFolder")
      enabled: !row.account.expired
      foreground: row.adding ? Commons.Color.accent : row.ctx.foreground
      fontFamily: row.ctx.fontFamily
      onClicked: { row.adding = !row.adding; row.ctx.confirmRemove = "" }
    }
    PanelActionButton {
      id: removeButton
      iconText: "\u{F0343}"
      tooltipText: row.ctx.tr.t("disconnect")
      foreground: row.ctx.foreground
      hoverColor: row.ctx.urgent
      fontFamily: row.ctx.fontFamily
      onClicked: {
        row.adding = false
        row.ctx.confirmRemove = row.ctx.confirmRemove === row.account.name ? "" : row.account.name
      }
    }
  }

  PanelLabel {
    ctx: row.ctx
    visible: row.account.pairs.length > 0
    text: row.ctx.tr.t("accountPairs").arg(row.account.pairs.join(", "))
    color: row.ctx.dim
  }

  Button {
    visible: row.account.expired
    text: row.ctx.tr.t("reauth")
    iconText: "\u{F0306}"
    enabled: !row.ctx.authorizing
    foreground: row.ctx.foreground
    bordered: true
    horizontalPadding: 8
    verticalPadding: 3
    iconSize: Style.font.bodySmall
    fontSize: Style.font.bodySmall
    onClicked: row.ctx.reauth(row.account.name)
  }

  // Adicionar pasta: modo e pasta sugerida.
  Column {
    visible: row.adding
    width: parent.width
    spacing: Style.space(6)
    ButtonGroup {
      options: [
        { value: "on-demand", label: row.ctx.tr.t("modeOnDemand") },
        { value: "mirror", label: row.ctx.tr.t("modeMirror") }
      ]
      value: row.addMode
      foreground: row.ctx.foreground
      fontFamily: row.ctx.fontFamily
      fontSize: Style.font.bodySmall
      onChanged: function(v) { row.addMode = v }
    }
    PanelLabel {
      ctx: row.ctx
      text: (row.addMode === "on-demand" ? row.ctx.tr.t("addOnDemandHint") : row.ctx.tr.t("addMirrorHint"))
        .arg(row.plan.local)
      color: row.ctx.dim
    }
    Row {
      spacing: Style.space(6)
      Button {
        text: row.ctx.tr.t("create")
        foreground: row.ctx.foreground
        bordered: true
        horizontalPadding: 8
        verticalPadding: 3
        fontSize: Style.font.bodySmall
        onClicked: { row.adding = false; row.ctx.run(row.plan.args) }
      }
      Button {
        text: row.ctx.tr.t("cancel")
        foreground: row.ctx.foreground
        horizontalPadding: 8
        verticalPadding: 3
        fontSize: Style.font.bodySmall
        onClicked: row.adding = false
      }
    }
  }

  // Confirmação antes de desconectar.
  Column {
    visible: row.ctx.confirmRemove === row.account.name
    width: parent.width
    spacing: Style.space(6)
    PanelLabel {
      ctx: row.ctx
      text: row.account.pairs.length > 0
        ? row.ctx.tr.t("confirmDisconnectPairs").arg(row.account.label || row.account.name).arg(row.account.pairs.join(", "))
        : row.ctx.tr.t("confirmDisconnect").arg(row.account.label || row.account.name)
      color: row.ctx.urgent
    }
    Row {
      spacing: Style.space(6)
      Button {
        text: row.ctx.tr.t("confirm")
        foreground: row.ctx.urgent
        bordered: true
        horizontalPadding: 8
        verticalPadding: 3
        fontSize: Style.font.bodySmall
        onClicked: row.ctx.disconnect(row.account.name)
      }
      Button {
        text: row.ctx.tr.t("cancel")
        foreground: row.ctx.foreground
        horizontalPadding: 8
        verticalPadding: 3
        fontSize: Style.font.bodySmall
        onClicked: row.ctx.confirmRemove = ""
      }
    }
  }
}
