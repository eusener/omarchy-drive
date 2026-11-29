import QtQuick
import qs.Commons

// Texto do painel. Sempre PlainText: nomes de arquivo, e-mails e erros vêm de fora.
Text {
  required property var ctx
  width: parent ? parent.width : implicitWidth
  textFormat: Text.PlainText
  wrapMode: Text.WordWrap
  font.family: ctx.fontFamily
  font.pixelSize: Style.font.bodySmall
}
