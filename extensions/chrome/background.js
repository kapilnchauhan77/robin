// Robin browser bridge. Talks to robin-native-host (com.robin.native), which relays to Robin.app.
// Request from Robin: {id, cmd, args}. Answer: {id, ok, data?} or {id, ok:false, error}.
// Page contents go back to Robin only, never anywhere else, and are not stored here.

const HOST = "com.robin.native";
const MAX_TEXT_BYTES = 20 * 1024;
let port = null;

function connect() {
  if (port) return;
  try {
    port = chrome.runtime.connectNative(HOST);
  } catch (e) {
    port = null;
    return;
  }
  port.onMessage.addListener(onRequest);
  port.onDisconnect.addListener(() => {
    void chrome.runtime.lastError; // read it so Chrome does not log it
    port = null;
  });
}

chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(() => {
  chrome.alarms.create("robin-keepalive", { periodInMinutes: 1 });
  connect();
});
chrome.alarms.onAlarm.addListener(connect);
connect();

async function onRequest(msg) {
  if (!msg || typeof msg.id !== "string" || typeof msg.cmd !== "string") return;
  const reply = (obj) => {
    if (port) port.postMessage({ id: msg.id, ...obj });
  };
  try {
    const h = handlers[msg.cmd];
    if (!h) return reply({ ok: false, error: "unknown command" });
    const data = await h(msg.args && typeof msg.args === "object" ? msg.args : {});
    reply({ ok: true, data });
  } catch (e) {
    reply({ ok: false, error: String((e && e.message) || e).slice(0, 200) });
  }
}

async function targetTab(args) {
  if (Number.isInteger(args.tab)) return chrome.tabs.get(args.tab);
  const [t] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  if (!t) throw new Error("no active tab");
  return t;
}

function cutBytes(s, max) {
  const enc = new TextEncoder().encode(s);
  if (enc.length <= max) return [s, false];
  let out = new TextDecoder().decode(enc.slice(0, max));
  while (out.endsWith("\uFFFD")) out = out.slice(0, -1);
  return [out, true];
}

async function inPage(tabId, func, args) {
  let res;
  try {
    res = await chrome.scripting.executeScript({ target: { tabId }, func, args });
  } catch (e) {
    throw new Error("this page cannot be read or changed");
  }
  const r = res && res[0] && res[0].result;
  if (!r) throw new Error("no answer from the page");
  if (r.error) throw new Error(r.error);
  return r;
}

const handlers = {
  async tabs() {
    const tabs = await chrome.tabs.query({});
    return tabs.slice(0, 100).map((t) => ({
      id: t.id,
      window: t.windowId,
      title: (t.title || "").slice(0, 120),
      url: (t.url || "").slice(0, 300),
      active: !!t.active,
    }));
  },

  async open(args) {
    let u;
    try {
      u = new URL(String(args.url));
    } catch (e) {
      throw new Error("not a URL");
    }
    if (u.protocol !== "https:") throw new Error("https only");
    const t = await chrome.tabs.create({ url: u.href, active: true });
    return { tab: t.id };
  },

  async read(args) {
    const tab = await targetTab(args);
    const r = await inPage(tab.id, () => {
      const root = document.querySelector("article, main, [role=main]") || document.body;
      const text = ((root && root.innerText) || "").replace(/[ \t]+\n/g, "\n").replace(/\n{3,}/g, "\n\n").trim();
      return { text };
    }, []);
    const [text, truncated] = cutBytes(r.text, MAX_TEXT_BYTES);
    return { tab: tab.id, title: (tab.title || "").slice(0, 200), url: (tab.url || "").slice(0, 300), text, truncated };
  },

  async click(args) {
    const tab = await targetTab(args);
    const selector = typeof args.selector === "string" ? args.selector : null;
    const text = typeof args.text === "string" ? args.text : null;
    if (!!selector === !!text) throw new Error("give a selector or text, not both");
    const r = await inPage(tab.id, (selector, text) => {
      const visible = (el) => {
        const b = el.getBoundingClientRect();
        const cs = getComputedStyle(el);
        return b.width > 0 && b.height > 0 && cs.visibility !== "hidden" && cs.display !== "none";
      };
      let el = null;
      let matches = 0;
      if (selector) {
        try {
          el = document.querySelector(selector);
        } catch (e) {
          return { error: "bad selector" };
        }
        matches = el ? 1 : 0;
      } else {
        const norm = (s) => (s || "").replace(/\s+/g, " ").trim().toLowerCase();
        const want = norm(text);
        const all = [...document.querySelectorAll("a, button, [role=button], [role=link], [role=menuitem], [role=tab], input[type=submit], input[type=button], summary, label")].filter(visible);
        const label = (e) => norm(e.innerText || e.value || e.getAttribute("aria-label"));
        // Only a single exact match is clicked. Zero or several is an error that names the count.
        const pick = all.filter((e) => label(e) === want);
        matches = pick.length;
        if (matches > 1) return { error: "text matches " + matches + " elements, not one: use a selector" };
        el = pick[0] || null;
      }
      if (!el) return { error: "text matches 0 elements" };
      el.scrollIntoView({ block: "center" });
      el.click();
      return { clicked: true, tag: el.tagName.toLowerCase(), matches };
    }, [selector, text]);
    return { clicked: true, tag: r.tag, matches: r.matches };
  },

  async fill(args) {
    const tab = await targetTab(args);
    if (typeof args.selector !== "string" || typeof args.text !== "string") throw new Error("selector and text needed");
    const r = await inPage(tab.id, (selector, text) => {
      let el;
      try {
        el = document.querySelector(selector);
      } catch (e) {
        return { error: "bad selector" };
      }
      if (!el) return { error: "nothing matches" };
      const tag = el.tagName.toLowerCase();
      const type = (el.getAttribute("type") || "text").toLowerCase();
      const refuse = { error: "refused: this field is not filled by Robin" };
      const secretAuto = /current-password|new-password|one-time-code|cc-number|cc-csc|cc-exp/i;
      const secretField = (e) =>
        e.type === "password" ||
        (e.getAttribute && (e.getAttribute("type") || "").toLowerCase() === "password") ||
        secretAuto.test((e.getAttribute && e.getAttribute("autocomplete")) || "") ||
        getComputedStyle(e).webkitTextSecurity !== undefined && getComputedStyle(e).webkitTextSecurity !== "none";
      if (tag === "input" && ["password", "file", "hidden"].includes(type)) return refuse;
      if (secretField(el)) return refuse;
      // a contentEditable inside (or holding) such a field
      if (el.isContentEditable && (el.closest("[autocomplete]") && secretAuto.test(el.closest("[autocomplete]").getAttribute("autocomplete")) || el.querySelector("input[type=password]") || el.closest("input[type=password]"))) return refuse;
      el.focus();
      if (tag === "input" || tag === "textarea") {
        const proto = tag === "input" ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
        Object.getOwnPropertyDescriptor(proto, "value").set.call(el, text);
      } else if (el.isContentEditable) {
        el.textContent = text;
      } else {
        return { error: "not a text field" };
      }
      el.dispatchEvent(new Event("input", { bubbles: true }));
      el.dispatchEvent(new Event("change", { bubbles: true }));
      return { filled: true };
    }, [args.selector, args.text]);
    return { filled: r.filled === true };
  },
};
