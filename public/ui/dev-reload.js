/*
 * Development only (see support.LiveReload): reload the page when the
 * server restarts (air). The event stream sends the server's boot id;
 * after a restart the browser reconnects on its own and gets a new one.
 * Only a visible tab keeps a connection open (browsers allow about six per
 * site over HTTP/1.1); a tab coming back into view reconnects and reloads
 * if the server restarted meanwhile. Plain ES5.
 */
(function (w, d) {
  'use strict';

  if (!w.EventSource) {
    return;
  }

  var boot = null;
  var source = null;

  function open() {
    if (source) {
      return;
    }
    source = new w.EventSource('/dev/reload');
    source.onmessage = function (event) {
      if (boot === null) {
        boot = event.data;
      } else if (event.data !== boot) {
        w.location.reload();
      }
    };
  }

  function close() {
    if (source) {
      source.close();
      source = null;
    }
  }

  d.addEventListener('visibilitychange', function () {
    if (d.hidden) {
      close();
    } else {
      open();
    }
  });
  w.addEventListener('pagehide', close);

  if (!d.hidden) {
    open();
  }
})(window, document);
