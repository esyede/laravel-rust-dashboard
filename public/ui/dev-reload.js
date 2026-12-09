/*
 * Development only (APP_ENV=local with DEV_LIVE_RELOAD=true, as under
 * `laravel dev`): reload the page when the server restarts. The event
 * stream on /dev/reload sends the server's boot id;
 * after a restart the page reconnects and gets a new one.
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
    // Reconnect after half a second rather than the browser's default of a
    // few, so the page reloads as soon as the restarted server answers.
    source.onerror = function () {
      close();
      w.setTimeout(function () {
        if (!d.hidden) {
          open();
        }
      }, 500);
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
