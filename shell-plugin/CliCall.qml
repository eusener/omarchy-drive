import QtQuick
import Quickshell.Io

// Roda a CLI do omarchy-drive e entrega stdout, stderr e o código de saída
// quando tudo terminou (a saída é dado não confiável: quem usa valida).
Item {
  id: call
  visible: false
  property bool busy: proc.running
  property string _out: ""
  property string _err: ""
  property int _code: -1
  property int _pending: 0

  signal finished(string out, string err, int code)

  function start(args) {
    if (proc.running) return false
    _out = ""; _err = ""; _code = -1; _pending = 3
    proc.command = args
    proc.running = true
    return true
  }

  function _settle() {
    _pending -= 1
    if (_pending === 0) call.finished(_out, _err, _code)
  }

  Process {
    id: proc
    running: false
    stdout: StdioCollector {
      waitForEnd: true
      onStreamFinished: { call._out = text; call._settle() }
    }
    stderr: StdioCollector {
      waitForEnd: true
      onStreamFinished: { call._err = text; call._settle() }
    }
    onExited: function(exitCode) { call._code = exitCode; call._settle() }
  }
}
