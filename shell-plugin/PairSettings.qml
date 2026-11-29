import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

// Configuração de um par, expandida dentro do cartão: modo, limite do cache,
// liberar espaço, manter tudo offline e remover. Ações destrutivas ou caras
// pedem confirmação aqui mesmo.
Column {
  id: settings
  required property var ctx
  required property var pair
  readonly property bool onDemand: pair.onDemand
  // Confirmação pendente: "", "mode", "free", "pinAll" ou "remove".
  property string confirming: ""
  property string targetMode: ""
  property var estimate: null
  property string error: ""
  readonly property real gb: 1024 * 1024 * 1024

  width: parent ? parent.width : implicitWidth
  spacing: Style.space(8)
  topPadding: Style.space(4)

  function reset() { confirming = ""; estimate = null; error = "" }

  CliCall {
    id: estimateCall
    onFinished: function(out, err, code) {
      if (code !== 0) { settings.error = err.trim(); settings.confirming = ""; return }
      settings.estimate = Model.parseEstimate(out)
      settings.confirming = settings.estimate ? "mode" : ""
    }
  }
  CliCall {
    id: switchCall
    onFinished: function(out, err, code) {
      settings.reset()
      if (code !== 0) settings.error = err.trim().replace(/^Error: /, "")
    }
  }

  // Modo.
  PanelLabel { ctx: settings.ctx; text: settings.ctx.tr.t("mode"); color: settings.ctx.dim }
  ButtonGroup {
    options: [
      { value: "mirror", label: settings.ctx.tr.t("modeMirror") },
      { value: "on-demand", label: settings.ctx.tr.t("modeOnDemand") }
    ]
    value: settings.onDemand ? "on-demand" : "mirror"
    enabled: !switchCall.busy && settings.pair.switching === ""
    foreground: settings.ctx.foreground
    fontFamily: settings.ctx.fontFamily
    fontSize: Style.font.bodySmall
    onChanged: function(v) {
      if ((v === "on-demand") === settings.onDemand) return
      settings.reset()
      settings.targetMode = v
      estimateCall.start([settings.ctx.cli, "pair", "mode", settings.pair.name, v, "--dry-run", "--json"])
    }
  }
  PanelLabel {
    ctx: settings.ctx
    visible: estimateCall.busy || switchCall.busy
    text: switchCall.busy ? settings.ctx.tr.t("switchingWait") : settings.ctx.tr.t("estimating")
    color: settings.ctx.dim
  }

  // Confirmação da troca, com a estimativa.
  Column {
    visible: settings.confirming === "mode" && settings.estimate !== null
    width: parent.width
    spacing: Style.space(6)
    PanelLabel {
      ctx: settings.ctx
      color: settings.estimate && !settings.estimate.fits ? settings.ctx.urgent : settings.ctx.foreground
      text: {
        var e = settings.estimate
        if (!e) return ""
        var fmt = Commons.I18n.formatNumber
        if (e.to === "on-demand")
          return settings.ctx.tr.t("confirmToOnDemand").arg(Model.humanBytes(e.reuseBytes, fmt))
        var t = settings.ctx.tr.t("confirmToMirror")
          .arg(Model.humanBytes(e.downloadBytes, fmt))
          .arg(Model.humanBytes(e.freeBytes, fmt))
        return e.fits ? t : t + " " + settings.ctx.tr.t("notEnoughSpace")
      }
    }
    Row {
      spacing: Style.space(6)
      Button {
        text: settings.ctx.tr.t("confirm")
        enabled: settings.estimate !== null && settings.estimate.fits
        foreground: settings.ctx.foreground
        bordered: true
        horizontalPadding: 8
        verticalPadding: 3
        fontSize: Style.font.bodySmall
        onClicked: {
          settings.confirming = ""
          switchCall.start([settings.ctx.cli, "pair", "mode", settings.pair.name, settings.targetMode])
        }
      }
      Button {
        text: settings.ctx.tr.t("cancel")
        foreground: settings.ctx.foreground
        horizontalPadding: 8
        verticalPadding: 3
        fontSize: Style.font.bodySmall
        onClicked: settings.reset()
      }
    }
  }

  // Limite do cache (sob demanda).
  Row {
    visible: settings.onDemand
    width: parent.width
    spacing: Style.space(8)
    PanelLabel {
      ctx: settings.ctx
      width: parent.width / 2
      text: settings.ctx.tr.t("cacheLimit")
      color: settings.ctx.dim
      anchors.verticalCenter: parent.verticalCenter
    }
    Dropdown {
      width: parent.width / 2 - Style.space(8)
      showLabel: false
      fontFamily: settings.ctx.fontFamily
      value: String(Math.round(settings.pair.cacheLimit / settings.gb))
      options: {
        var opts = [5, 10, 20, 50]
        var cur = Math.round(settings.pair.cacheLimit / settings.gb)
        if (cur > 0 && opts.indexOf(cur) < 0) opts.push(cur)
        opts.sort(function(a, b) { return a - b })
        return opts.map(function(g) { return { value: String(g), label: g + " GB" } })
      }
      onChanged: function(v) {
        if (Number(v) * settings.gb !== settings.pair.cacheLimit)
          settings.ctx.run(["pair", "set", settings.pair.name, "--cache-max", v])
      }
    }
  }

  // Ações sobre o par.
  Flow {
    width: parent.width
    spacing: Style.space(6)
    Button {
      visible: settings.onDemand
      text: settings.ctx.tr.t("freeAll")
      iconText: "\u{F0163}"
      foreground: settings.ctx.foreground
      bordered: true
      horizontalPadding: 8
      verticalPadding: 3
      iconSize: Style.font.bodySmall
      fontSize: Style.font.bodySmall
      onClicked: { settings.reset(); settings.confirming = "free" }
    }
    Button {
      visible: settings.onDemand
      text: settings.ctx.tr.t("pinAll")
      iconText: "\u{F0403}"
      foreground: settings.ctx.foreground
      bordered: true
      horizontalPadding: 8
      verticalPadding: 3
      iconSize: Style.font.bodySmall
      fontSize: Style.font.bodySmall
      onClicked: { settings.reset(); settings.confirming = "pinAll" }
    }
    Button {
      text: settings.ctx.tr.t("removePair")
      iconText: "\u{F0A7A}"
      foreground: settings.ctx.urgent
      bordered: true
      horizontalPadding: 8
      verticalPadding: 3
      iconSize: Style.font.bodySmall
      fontSize: Style.font.bodySmall
      onClicked: { settings.reset(); settings.confirming = "remove" }
    }
  }

  // Confirmação das ações acima.
  Column {
    visible: settings.confirming === "free" || settings.confirming === "pinAll" || settings.confirming === "remove"
    width: parent.width
    spacing: Style.space(6)
    PanelLabel {
      ctx: settings.ctx
      color: settings.confirming === "remove" ? settings.ctx.urgent : settings.ctx.foreground
      text: settings.confirming === "free" ? settings.ctx.tr.t("confirmFreeAll")
        : settings.confirming === "pinAll"
          ? settings.ctx.tr.t("confirmPinAll").arg(Model.humanBytes(settings.pair.quotaUsed, Commons.I18n.formatNumber))
          : settings.ctx.tr.t("confirmRemovePair").arg(settings.pair.name)
    }
    Row {
      spacing: Style.space(6)
      Button {
        text: settings.ctx.tr.t("confirm")
        foreground: settings.confirming === "remove" ? settings.ctx.urgent : settings.ctx.foreground
        bordered: true
        horizontalPadding: 8
        verticalPadding: 3
        fontSize: Style.font.bodySmall
        onClicked: {
          var c = settings.confirming
          settings.reset()
          if (c === "free") settings.ctx.run(["free", settings.pair.local])
          else if (c === "pinAll") settings.ctx.run(["pin", settings.pair.local])
          else if (c === "remove") { settings.ctx.expanded = ""; settings.ctx.run(["pair", "remove", settings.pair.name]) }
        }
      }
      Button {
        text: settings.ctx.tr.t("cancel")
        foreground: settings.ctx.foreground
        horizontalPadding: 8
        verticalPadding: 3
        fontSize: Style.font.bodySmall
        onClicked: settings.reset()
      }
    }
  }

  PanelLabel {
    ctx: settings.ctx
    visible: settings.error !== ""
    text: settings.error
    color: settings.ctx.urgent
  }
}
