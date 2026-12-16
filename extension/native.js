// One open line to the core for the frequent "how are the downloads?" question, instead of
// starting a new core process every second. The core answers in the order it was asked, so
// answers are matched first in, first out. close() ends the line (and that core process); the
// next ask opens a new one. If no line can be opened, each ask falls back to its own process.
// Only quick questions belong here: a slow one (updating a tool) would hold up the ones behind it.
function nativeLine(hostName) {
  let port = null;
  let waiting = [];

  function drop(err) {
    const w = waiting;
    waiting = [];
    port = null;
    for (const p of w) p.reject(err);
  }

  function open() {
    const p = browser.runtime.connectNative(hostName);
    p.onMessage.addListener((msg) => {
      if (port !== p) return; // a late answer on a line that is gone: nobody on this line is waiting
      const w = waiting.shift();
      if (w) w.resolve(msg);
    });
    p.onDisconnect.addListener((q) => {
      if (port !== p) return; // an old line that was already replaced or closed
      const e = (q && q.error) || browser.runtime.lastError;
      drop(new Error((e && e.message) || "the core closed the connection"));
    });
    return p;
  }

  return {
    ask(msg) {
      if (!port) {
        try {
          port = open();
        } catch (_) {
          port = null;
          return browser.runtime.sendNativeMessage(hostName, msg);
        }
      }
      return new Promise((resolve, reject) => {
        waiting.push({ resolve, reject });
        try {
          port.postMessage(msg);
        } catch (e) {
          drop(e);
        }
      });
    },
    close() {
      if (!port) return;
      const p = port;
      drop(new Error("closed"));
      try {
        p.disconnect();
      } catch (_) {}
    },
  };
}
