/*
 * Date range picker for list filters (views.DateRange). Plain ES5, no build
 * step; loaded before Alpine so the component exists when Alpine starts.
 *
 * Two months side by side, quick presets on the left, Cancel/Apply below.
 * Days are YYYY-MM-DD strings of the app's display timezone (<html
 * data-timezone>), whatever the browser's own zone; Apply writes them to the
 * hidden from/to inputs and submits the surrounding GET form.
 */
(function (d) {
  'use strict';

  function pad(n) { return (n < 10 ? '0' : '') + n; }
  // now is the wall clock of the display timezone as a local Date: "today"
  // and the Today button follow the app's zone, not the browser's.
  var zone = d.documentElement.getAttribute('data-timezone');
  var wall = null;
  try {
    if (zone) wall = new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric' });
  } catch (e) { wall = null; }
  function now() {
    if (!wall) return new Date();
    var p = {};
    wall.formatToParts(new Date()).forEach(function (part) { p[part.type] = +part.value; });
    return new Date(p.year, p.month - 1, p.day, p.hour, p.minute);
  }
  function iso(date) { return date.getFullYear() + '-' + pad(date.getMonth() + 1) + '-' + pad(date.getDate()); }
  function parse(value) {
    var m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value || '');
    return m ? new Date(+m[1], +m[2] - 1, +m[3]) : null;
  }
  function addDays(date, n) { return new Date(date.getFullYear(), date.getMonth(), date.getDate() + n); }
  function monthStart(date) { return new Date(date.getFullYear(), date.getMonth(), 1); }
  function addMonths(date, n) { return new Date(date.getFullYear(), date.getMonth() + n, 1); }

  // keyStep maps a key to a move: days, or months (m) for PageUp/PageDown
  // (Shift = a year). null = not a navigation key.
  function keyStep(event, date) {
    switch (event.key) {
      case 'ArrowLeft': return { days: -1 };
      case 'ArrowRight': return { days: 1 };
      case 'ArrowUp': return { days: -7 };
      case 'ArrowDown': return { days: 7 };
      case 'Home': return { days: -date.getDay() };
      case 'End': return { days: 6 - date.getDay() };
      case 'PageUp': return { months: event.shiftKey ? -12 : -1 };
      case 'PageDown': return { months: event.shiftKey ? 12 : 1 };
    }
    return null;
  }

  function stepDate(date, step) {
    if (step.days) return addDays(date, step.days);
    var target = new Date(date.getFullYear(), date.getMonth() + step.months, 1);
    var last = new Date(target.getFullYear(), target.getMonth() + 1, 0).getDate();
    return new Date(target.getFullYear(), target.getMonth(), Math.min(date.getDate(), last));
  }

  // focusDay moves keyboard focus to the day button (roving tabindex).
  // Deferred: the panel must be shown (x-show) before a button can focus.
  function focusDay(root, day) {
    setTimeout(function () {
      var button = root.querySelector('td:not(.is-out) button[data-day="' + day + '"]');
      if (button) button.focus();
    }, 20);
  }

  // presets resolve to [from, to] relative to today.
  function presetRange(key) {
    var t = now();
    var today = new Date(t.getFullYear(), t.getMonth(), t.getDate());
    switch (key) {
      case 'today': return [today, today];
      case 'yesterday': return [addDays(today, -1), addDays(today, -1)];
      case 'last_30': return [addDays(today, -29), today];
      case 'last_90': return [addDays(today, -89), today];
      case 'this_month': return [monthStart(today), today];
      case 'this_year': return [new Date(today.getFullYear(), 0, 1), today];
      case 'last_year': return [new Date(today.getFullYear() - 1, 0, 1), new Date(today.getFullYear() - 1, 11, 31)];
    }
    return null;
  }

  function factory(from, to) {
    return {
      open: false,
      from: from || '',
      to: to || '',
      draftFrom: from || '',
      draftTo: to || '',
      hover: '',
      activePreset: '',
      view: monthStart(now()),
      weekdays: [],
      locale: 'en',
      field: '',

      init: function () {
        this.locale = this.$el.getAttribute('data-locale') || d.documentElement.lang || 'en';
        this.field = this.$el.getAttribute('data-field') || '';
        var fmt = new Intl.DateTimeFormat(this.locale, { weekday: 'narrow' });
        // 2026-11-29 is a Sunday: the week starts on Sunday.
        for (var i = 0; i < 7; i++) this.weekdays.push(fmt.format(new Date(2026, 10, 29 + i)));
      },

      // The right month shows the end of the range (or this month).
      focus: function () {
        var end = parse(this.draftTo) || parse(this.draftFrom) || now();
        this.view = addMonths(monthStart(end), -1);
      },

      toggle: function () {
        if (this.open) return this.cancel();
        this.draftFrom = this.from;
        this.draftTo = this.to;
        this.activePreset = '';
        this.focus();
        this.focusOn = this.draftTo || this.draftFrom || iso(now());
        this.open = true;
        focusDay(this.$root, this.focusOn);
      },

      // Keyboard: arrows / Home / End / PageUp / PageDown move, Enter picks.
      key: function (event) {
        var current = parse(this.focusOn) || now();
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          this.pick(this.focusOn);
          return;
        }
        var step = keyStep(event, current);
        if (!step) return;
        event.preventDefault();
        var next = stepDate(current, step);
        this.focusOn = iso(next);
        this.hover = this.focusOn;
        // Keep the focused day in one of the two visible months.
        if (next < this.view) this.view = monthStart(next);
        else if (next >= addMonths(this.view, 2)) this.view = addMonths(monthStart(next), -1);
        focusDay(this.$root, this.focusOn);
      },

      focusOn: '',

      cancel: function () {
        this.open = false;
        this.hover = '';
      },

      shift: function (months) { this.view = addMonths(this.view, months); },

      preset: function (key) {
        var range = presetRange(key);
        if (!range) return;
        this.draftFrom = iso(range[0]);
        this.draftTo = iso(range[1]);
        this.activePreset = key;
        this.focus();
      },

      // First click starts a range, the second ends it (in either order).
      pick: function (day) {
        this.activePreset = '';
        if (!this.draftFrom || this.draftTo) {
          this.draftFrom = day;
          this.draftTo = '';
        } else if (day < this.draftFrom) {
          this.draftTo = this.draftFrom;
          this.draftFrom = day;
        } else {
          this.draftTo = day;
        }
      },

      submit: function () {
        var form = this.$root.closest('form');
        this.$nextTick(function () { if (form) form.requestSubmit(); });
      },

      apply: function () {
        if (!this.draftFrom) return;
        this.from = this.draftFrom;
        this.to = this.draftTo || this.draftFrom;
        this.open = false;
        this.submit();
      },

      clear: function () {
        this.from = this.to = this.draftFrom = this.draftTo = '';
        this.open = false;
        this.submit();
      },

      format: function (value, noYear) {
        var date = parse(value);
        var opts = noYear ? { day: 'numeric', month: 'short' } : { day: 'numeric', month: 'short', year: 'numeric' };
        return date ? date.toLocaleDateString(this.locale, opts) : '';
      },

      range: function (from, to) {
        if (!from) return '';
        if (!to || to === from) return this.format(from);
        // Same year: write it once ("1 Nov – 30 Nov 2026").
        return this.format(from, from.slice(0, 4) === to.slice(0, 4)) + ' – ' + this.format(to);
      },

      // label: the trigger text, prefixed with what is filtered ("Joined: …").
      label: function () {
        var text = this.range(this.from, this.to);
        return text && this.field ? this.field + ': ' + text : text;
      },

      // draftLabel: the selection inside the open panel.
      draftLabel: function () { return this.range(this.draftFrom, this.draftTo); },

      title: function () {
        var right = addMonths(this.view, 1);
        var month = new Intl.DateTimeFormat(this.locale, { month: 'long' });
        if (this.view.getFullYear() === right.getFullYear()) {
          return month.format(this.view) + ' – ' + month.format(right) + ' ' + right.getFullYear();
        }
        return month.format(this.view) + ' ' + this.view.getFullYear() + ' – ' + month.format(right) + ' ' + right.getFullYear();
      },

      // months: the two visible months as 6 weeks of 7 days each.
      months: function () {
        var out = [];
        for (var m = 0; m < 2; m++) {
          var first = addMonths(this.view, m);
          var cursor = addDays(first, -first.getDay());
          var weeks = [];
          for (var w = 0; w < 6; w++) {
            var week = [];
            var inMonth = false;
            for (var i = 0; i < 7; i++) {
              var outside = cursor.getMonth() !== first.getMonth();
              inMonth = inMonth || !outside;
              week.push({ iso: iso(cursor), n: cursor.getDate(), out: outside });
              cursor = addDays(cursor, 1);
            }
            if (inMonth) weeks.push(week); // only weeks that touch the month
          }
          out.push({ key: iso(first), weeks: weeks });
        }
        return out;
      },

      dayClass: function (day) {
        var from = this.draftFrom;
        var to = this.draftTo || (from && this.hover > from ? this.hover : '');
        return {
          'is-out': day.out,
          'is-today': day.iso === iso(now()),
          'is-start': !day.out && day.iso === from,
          'is-end': !day.out && day.iso === (to || from),
          'is-range': !day.out && from && to && day.iso > from && day.iso < to,
          'is-focus': !day.out && day.iso === this.focusOn,
        };
      },
    };
  }

  // Single date (or date + time) picker for forms (views.DatePicker): one
  // month, Today / Clear, and hour/minute selects when it holds a time. The
  // hidden input keeps the native formats (YYYY-MM-DD, YYYY-MM-DDTHH:MM), so
  // the server reads it exactly like the browser's own pickers.
  function picker(value, withTime) {
    return {
      open: false,
      value: value || '',
      withTime: !!withTime,
      hour: '09',
      minute: '00',
      view: monthStart(now()),
      weekdays: [],
      locale: 'en',
      min: '',
      max: '',
      focusOn: '',

      init: function () {
        this.locale = this.$el.getAttribute('data-locale') || d.documentElement.lang || 'en';
        this.min = this.$el.getAttribute('data-min') || '';
        this.max = this.$el.getAttribute('data-max') || '';
        var fmt = new Intl.DateTimeFormat(this.locale, { weekday: 'narrow' });
        for (var i = 0; i < 7; i++) this.weekdays.push(fmt.format(new Date(2026, 10, 29 + i)));
        var parts = this.parts();
        if (parts.hour) { this.hour = parts.hour; this.minute = parts.minute; }
        this.view = monthStart(parse(parts.date) || now());
      },

      parts: function () {
        var m = /^(\d{4}-\d{2}-\d{2})(?:T(\d{2}):(\d{2}))?/.exec(this.value || '');
        return m ? { date: m[1], hour: m[2], minute: m[3] } : { date: '' };
      },

      up: false,

      // Opens below the field, or above it when the window has no room.
      toggle: function () {
        this.open = !this.open;
        if (!this.open) return;
        this.view = monthStart(parse(this.parts().date) || now());
        var rect = this.$root.getBoundingClientRect();
        var needed = this.withTime ? 430 : 380;
        this.up = window.innerHeight - rect.bottom < needed && rect.top > needed;
        this.focusOn = this.clamp(this.parts().date || iso(now()));
        this.view = monthStart(parse(this.focusOn));
        focusDay(this.$root, this.focusOn);
      },

      // Outside min/max (YYYY-MM-DD, inclusive): shown, not pickable.
      disabled: function (day) {
        // Always a boolean: Alpine keeps a boolean attribute for '' (only
        // false / null / undefined remove it), so '' would disable every day.
        return !!((this.min && day < this.min) || (this.max && day > this.max));
      },

      clamp: function (day) {
        if (this.min && day < this.min) return this.min;
        if (this.max && day > this.max) return this.max;
        return day;
      },

      // Keyboard: arrows / Home / End / PageUp / PageDown move, Enter picks.
      key: function (event) {
        var current = parse(this.focusOn) || now();
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          this.pick(this.focusOn);
          return;
        }
        var step = keyStep(event, current);
        if (!step) return;
        event.preventDefault();
        this.focusOn = this.clamp(iso(stepDate(current, step)));
        this.view = monthStart(parse(this.focusOn));
        focusDay(this.$root, this.focusOn);
      },

      close: function () { this.open = false; },

      shift: function (months) { this.view = addMonths(this.view, months); },

      pick: function (day) {
        if (this.disabled(day)) return;
        this.focusOn = day;
        this.value = day + (this.withTime ? 'T' + this.hour + ':' + this.minute : '');
        if (!this.withTime) this.open = false;
      },

      setTime: function () {
        var date = this.parts().date || iso(now());
        this.value = date + 'T' + this.hour + ':' + this.minute;
      },

      today: function () {
        var at = now();
        if (this.disabled(iso(at))) return;
        if (this.withTime) { this.hour = pad(at.getHours()); this.minute = pad(at.getMinutes() - at.getMinutes() % 5); }
        this.view = monthStart(at);
        this.pick(iso(at));
      },

      clear: function () { this.value = ''; this.open = false; },

      label: function () {
        var parts = this.parts();
        var date = parse(parts.date);
        if (!date) return '';
        var text = date.toLocaleDateString(this.locale, { weekday: 'short', day: 'numeric', month: 'short', year: 'numeric' });
        return parts.hour ? text + ', ' + parts.hour + ':' + parts.minute : text;
      },

      title: function () {
        return new Intl.DateTimeFormat(this.locale, { month: 'long', year: 'numeric' }).format(this.view);
      },

      // Month / year jump (selects in the header).
      monthNames: function () {
        var fmt = new Intl.DateTimeFormat(this.locale, { month: 'short' });
        var out = [];
        for (var m = 0; m < 12; m++) out.push({ value: m, label: fmt.format(new Date(2026, m, 1)) });
        return out;
      },

      years: function () {
        var year = now().getFullYear();
        var from = Math.min(year - 10, this.view.getFullYear());
        var to = Math.max(year + 10, this.view.getFullYear());
        var out = [];
        for (var y = from; y <= to; y++) out.push(y);
        return out;
      },

      setMonth: function (month) { this.view = new Date(this.view.getFullYear(), +month, 1); },
      setYear: function (year) { this.view = new Date(+year, this.view.getMonth(), 1); },

      // weeks: only the weeks that touch the month (4–6 rows).
      weeks: function () {
        var cursor = addDays(this.view, -this.view.getDay());
        var out = [];
        for (var w = 0; w < 6; w++) {
          var week = [];
          var inMonth = false;
          for (var i = 0; i < 7; i++) {
            var out_ = cursor.getMonth() !== this.view.getMonth();
            inMonth = inMonth || !out_;
            week.push({ iso: iso(cursor), n: cursor.getDate(), out: out_ });
            cursor = addDays(cursor, 1);
          }
          if (inMonth) out.push(week);
        }
        return out;
      },

      dayClass: function (day) {
        var selected = !day.out && day.iso === this.parts().date;
        return {
          'is-out': day.out, 'is-today': day.iso === iso(now()), 'is-start': selected, 'is-end': selected,
          'is-disabled': this.disabled(day.iso), 'is-focus': !day.out && day.iso === this.focusOn
        };
      }
    };
  }

  // zoneField (views.ZoneSelect): the time now in the chosen zone (the
  // app's for an empty value), and the browser's own zone as a shortcut
  // while it is in the list and not already chosen.
  function zoneField() {
    return {
      now: '',
      device: '',
      init: function () {
        var select = this.$refs.select, self = this;
        var appZone = this.$el.getAttribute('data-app-zone') || 'UTC';
        var zone = '';
        try { zone = Intl.DateTimeFormat().resolvedOptions().timeZone || ''; } catch (e) { zone = ''; }
        var known = zone !== '' && [].some.call(select.options, function (o) { return o.value === zone; });
        var refresh = function () {
          self.device = known && (select.value || appZone) !== zone ? zone : '';
          self.now = clockIn(select.value || appZone);
        };
        select.addEventListener('change', refresh);
        refresh();
        this.timer = setInterval(refresh, 30000);
      },
      destroy: function () { clearInterval(this.timer); },
      use: function () {
        this.$refs.select.value = this.device;
        this.$refs.select.dispatchEvent(new Event('change'));
      }
    };
  }

  // clockIn is "YYYY-MM-DD HH:MM" now in zone ('' when the browser lacks it).
  function clockIn(zone) {
    try {
      var p = {};
      new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' })
        .formatToParts(new Date()).forEach(function (part) { p[part.type] = part.value; });
      return p.year + '-' + p.month + '-' + p.day + ' ' + p.hour + ':' + p.minute;
    } catch (e) { return ''; }
  }

  d.addEventListener('alpine:init', function () {
    window.Alpine.data('dateRange', factory);
    window.Alpine.data('datePicker', picker);
    window.Alpine.data('zoneField', zoneField);
  });
})(document);
