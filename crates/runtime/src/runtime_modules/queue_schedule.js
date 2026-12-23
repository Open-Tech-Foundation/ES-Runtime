
// ---------------------------------------------------------------------------
// Schedules (appended to queue.js, and sharing its scope)
// ---------------------------------------------------------------------------
//
// `cron` is the five fields everyone knows: minute, hour, day of the month,
// month, day of the week. As in cron, when both day fields are restricted a day
// that matches either will do.
//
// Where clocks change: a time the clock skips runs at the moment it would have
// been, a time it repeats runs once, and a schedule for every hour follows the
// hours as they pass.

const FIELDS = [
  { name: "minute", min: 0, max: 59 },
  { name: "hour", min: 0, max: 23 },
  { name: "day of the month", min: 1, max: 31 },
  { name: "month", min: 1, max: 12, names: ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"] },
  { name: "day of the week", min: 0, max: 7, names: ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"] },
];

function cronField(source, field, expression) {
  const bad = (why) => {
    throw new TypeError(`cron "${expression}": ${field.name} "${source}" ${why}`);
  };
  const number = (word) => {
    const named = field.names?.indexOf(word.toUpperCase()) ?? -1;
    if (named >= 0) return named + (field.min === 1 ? 1 : 0);
    if (!/^\d{1,2}$/.test(word)) bad("is not understood");
    const n = Number(word);
    if (n < field.min || n > field.max) bad(`is outside ${field.min}-${field.max}`);
    return n;
  };
  const values = new Set();
  for (const part of source.split(",")) {
    const [range, step, ...rest] = part.split("/");
    if (rest.length > 0 || (step !== undefined && !/^[1-9]\d?$/.test(step))) bad("is not understood");
    let from = field.min;
    let to = field.name === "day of the week" ? 6 : field.max;
    if (range !== "*") {
      const ends = range.split("-");
      if (ends.length > 2) bad("is not understood");
      from = number(ends[0]);
      if (ends.length === 2) to = number(ends[1]);
      else if (step === undefined) to = from;
      if (to < from) bad("runs backwards");
    }
    for (let n = from; n <= to; n += Number(step ?? 1)) values.add(field.max === 7 ? n % 7 : n);
  }
  return values;
}

/** A function from a time to the next one `expression` names after it. */
function cron(expression, timeZone) {
  const fields = String(expression).trim().split(/\s+/);
  if (fields.length !== 5) {
    throw new TypeError(`cron "${expression}": expected five fields — minute, hour, day of the month, month, day of the week`);
  }
  const [minutes, hours, days, months, weekdays] = fields.map((f, i) => cronField(f, FIELDS[i], expression));
  const anyDay = fields[2].startsWith("*");
  const anyWeekday = fields[4].startsWith("*");
  const onDay = (date) => {
    if (!months.has(date.month)) return false;
    const day = days.has(date.day);
    const weekday = weekdays.has(date.dayOfWeek % 7);
    return anyDay || anyWeekday ? day && weekday : day || weekday;
  };
  const sortedHours = [...hours].sort((a, b) => a - b);
  const sortedMinutes = [...minutes].sort((a, b) => a - b);

  return (after) => {
    const start = Temporal.Instant.fromEpochMilliseconds(after).toZonedDateTimeISO(timeZone);
    let date = start.toPlainDate();
    // Eight years holds every date there is: 29 February is that far apart at
    // most, across a century that skips one.
    for (let i = 0; i < 366 * 8 + 3; i++, date = date.add({ days: 1 })) {
      if (!onDay(date)) continue;
      if (hours.size === 24) {
        let at = (i === 0 ? start.round({ smallestUnit: "minute", roundingMode: "floor" }).add({ minutes: 1 }) : date.toZonedDateTime({ timeZone }));
        for (; at.toPlainDate().equals(date); at = at.add({ minutes: 1 })) {
          if (minutes.has(at.minute)) return at.epochMilliseconds;
        }
        continue;
      }
      for (const hour of sortedHours) {
        for (const minute of sortedMinutes) {
          const at = date.toZonedDateTime({ timeZone, plainTime: { hour, minute } }).epochMilliseconds;
          if (at > after) return at;
        }
      }
    }
    throw new TypeError(`cron "${expression}" names a date that does not come`);
  };
}

// The `schedules` of `serve()`, checked, each with the request it adds.
function readSchedules(list) {
  if (!Array.isArray(list)) throw new TypeError("serve({ schedules }): expected an array");
  const seen = new Set();
  return list.map((given) => {
    options(given, ["name", "task", "cron", "every", "timeZone", "payload", "priority"], "a schedule");
    const task = nameOf(given.task) ?? text(undefined, "a schedule's task", NAME_LIMIT);
    const name = given.name === undefined ? task : text(given.name, "a schedule's name", NAME_LIMIT);
    if (seen.has(name)) throw new TypeError(`two schedules are named "${name}" — give each its own name`);
    seen.add(name);
    if ((given.cron === undefined) === (given.every === undefined)) {
      throw new TypeError(`schedule "${name}": give either cron or every`);
    }
    let following;
    let spec;
    if (given.cron === undefined) {
      if (given.timeZone !== undefined) throw new TypeError(`schedule "${name}": timeZone goes with cron`);
      const every = duration(given.every, "every");
      if (every < 1000) throw new TypeError(`schedule "${name}": every must be at least a second`);
      following = (now) => now + every;
      spec = `every ${every}`;
    } else {
      const timeZone = given.timeZone ?? "UTC";
      try {
        following = cron(given.cron, timeZone);
        following(Date.now());
      } catch (e) {
        if (e instanceof TypeError) throw e;
        throw new TypeError(`schedule "${name}": "${timeZone}" is not a time zone`, { cause: e });
      }
      spec = `cron ${given.cron} ${timeZone}`;
    }
    // The key is what keeps one from starting while the last still runs.
    const request = addRequest(task, given.payload, {
      key: `schedule:${name}`,
      ...(given.priority === undefined ? {} : { priority: given.priority }),
    });
    return { name, request, following, spec, metaKey: `schedule:${name}` };
  });
}
