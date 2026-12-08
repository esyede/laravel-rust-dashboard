/*
 * Rich-text editor for news (views.RichEditor). Plain ES5 on contenteditable,
 * no build step; loaded before Alpine so the component exists when Alpine
 * starts. The HTML it produces is sanitized on the server (allowlist), so
 * this file only has to be convenient, not safe.
 *
 * - Toolbar: undo/redo, heading, bold/italic/underline/strike, lists,
 *   alignment, indent, rule, link, image (uploaded to data-upload).
 * - Paste inserts plain text (no foreign styles).
 * - The hidden <textarea name=…> always holds the current HTML.
 */
(function (d) {
  'use strict';

  var STATES = ['bold', 'italic', 'underline', 'strikeThrough', 'insertUnorderedList', 'insertOrderedList', 'justifyLeft', 'justifyCenter'];

  function csrf() {
    var m = d.querySelector('meta[name="csrf-token"]');
    return m ? m.getAttribute('content') : '';
  }

  function factory() {
    return {
      state: {},
      range: null,

      init: function () {
        var self = this;
        try { d.execCommand('defaultParagraphSeparator', false, 'p'); } catch (e) { /* older engines */ }
        if (!this.$refs.area.innerHTML.trim()) this.$refs.area.innerHTML = '<p><br></p>';
        this.sync();
        this.onSelection = function () { if (d.activeElement === self.$refs.area) self.refresh(); };
        d.addEventListener('selectionchange', this.onSelection);
      },

      destroy: function () {
        d.removeEventListener('selectionchange', this.onSelection);
      },

      cmd: function (name, value) {
        this.$refs.area.focus();
        d.execCommand(name, false, value || null);
        this.sync();
        this.refresh();
      },

      heading: function () {
        var block = String(d.queryCommandValue('formatBlock') || '').toLowerCase();
        this.cmd('formatBlock', block === 'h3' ? '<p>' : '<h3>');
      },

      // Link panel (no window.prompt): remember the selection, prefill the
      // address when the caret is in a link, apply / remove / cancel.
      linkOpen: false,
      linkUrl: '',
      linkError: false,
      linkAnchor: null,

      link: function () {
        var sel = window.getSelection();
        this.range = sel.rangeCount && this.$refs.area.contains(sel.anchorNode) ? sel.getRangeAt(0).cloneRange() : null;
        var node = sel.anchorNode;
        this.linkAnchor = null;
        while (node && node !== this.$refs.area) {
          if (node.nodeName === 'A') { this.linkAnchor = node; break; }
          node = node.parentNode;
        }
        this.linkUrl = this.linkAnchor ? this.linkAnchor.getAttribute('href') : '';
        this.linkError = false;
        this.linkOpen = true;
        var input = this.$refs.linkInput;
        setTimeout(function () { input.focus(); input.select(); }, 20);
      },

      restore: function () {
        this.$refs.area.focus();
        if (!this.range) return;
        var sel = window.getSelection();
        sel.removeAllRanges();
        sel.addRange(this.range);
      },

      applyLink: function () {
        var url = this.linkUrl.trim();
        if (url && !/^[a-z][a-z0-9+.-]*:/i.test(url)) url = 'https://' + url;
        if (!/^(https?:\/\/[^\s/]+\.[^\s]+|mailto:[^\s@]+@[^\s@]+)$/i.test(url)) {
          this.linkError = true;
          return;
        }
        this.restore();
        if (this.linkAnchor) {
          this.linkAnchor.setAttribute('href', url);
        } else if (!this.range || this.range.collapsed) {
          var a = d.createElement('a');
          a.href = url;
          a.textContent = url.replace(/^mailto:/i, '');
          d.execCommand('insertHTML', false, a.outerHTML);
        } else {
          d.execCommand('createLink', false, url);
        }
        this.linkOpen = false;
        this.sync();
      },

      removeLink: function () {
        this.restore();
        if (this.linkAnchor) {
          var range = d.createRange();
          range.selectNodeContents(this.linkAnchor);
          var sel = window.getSelection();
          sel.removeAllRanges();
          sel.addRange(range);
        }
        d.execCommand('unlink');
        this.linkOpen = false;
        this.sync();
      },

      closeLink: function () {
        this.linkOpen = false;
        this.restore();
      },

      // image: remember the caret, open the file picker, upload, insert.
      pickImage: function () {
        var sel = window.getSelection();
        this.range = sel.rangeCount && this.$refs.area.contains(sel.anchorNode) ? sel.getRangeAt(0).cloneRange() : null;
        this.$refs.file.click();
      },

      upload: function (event) {
        var self = this;
        var file = event.target.files[0];
        event.target.value = '';
        if (!file) return;
        var body = new FormData();
        body.append('image', file);
        fetch(this.$root.getAttribute('data-upload'), {
          method: 'POST', body: body, credentials: 'same-origin',
          headers: { 'X-CSRF-TOKEN': csrf(), Accept: 'application/json' }
        }).then(function (r) {
          return r.json().then(function (json) { return { ok: r.ok, json: json }; });
        }).then(function (res) {
          if (!res.ok || !res.json.url) {
            window.AdminLTE.toast({ type: 'danger', message: res.json.error || self.$root.getAttribute('data-msg-image') });
            return;
          }
          self.$refs.area.focus();
          if (self.range) {
            var sel = window.getSelection();
            sel.removeAllRanges();
            sel.addRange(self.range);
          }
          self.cmd('insertImage', res.json.url);
        }).catch(function () {
          window.AdminLTE.toast({ type: 'danger', message: self.$root.getAttribute('data-msg-image') });
        });
      },

      paste: function (event) {
        var data = event.clipboardData || window.clipboardData;
        if (!data) return;
        event.preventDefault();
        d.execCommand('insertText', false, data.getData('text/plain'));
        this.sync();
      },

      // sync keeps the textarea current and tells listeners (the preview).
      sync: function () {
        this.$refs.field.value = this.$refs.area.innerHTML;
        this.$root.dispatchEvent(new CustomEvent('rich-change', { detail: this.$refs.field.value, bubbles: true }));
      },

      refresh: function () {
        var state = {};
        STATES.forEach(function (name) {
          try { state[name] = d.queryCommandState(name); } catch (e) { state[name] = false; }
        });
        try { state.heading = String(d.queryCommandValue('formatBlock') || '').toLowerCase() === 'h3'; } catch (e) { state.heading = false; }
        this.state = state;
      }
    };
  }

  d.addEventListener('alpine:init', function () {
    window.Alpine.data('richEditor', factory);
  });
})(document);
