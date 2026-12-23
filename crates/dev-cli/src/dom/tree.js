// The mutable core of esdev's test-only DOM. It is a factory rather than a
// global installer so the test runner can create one isolated realm per file.
// Public classes keep state in symbols: framework code inspecting an element
// sees the DOM surface, not the linked-list bookkeeping behind it.

const SLOT = Symbol("esdev DOM slots");
const ATTRS = Symbol("esdev DOM attributes");
const NAMED_ATTRIBUTES = Symbol("esdev DOM named attributes");
const CLASS_LIST = Symbol("esdev DOM class list");
const DATASET = Symbol("esdev DOM dataset");
const DATA = Symbol("esdev DOM character data");
const SELECTED = Symbol("esdev DOM option selected state");
const TEMPLATE_CONTENT = Symbol("esdev DOM template content");
const VALIDITY = Symbol("esdev DOM validity state");
const VALIDITY_CONTROL = Symbol("esdev DOM validity control");
const IMPLEMENTATION = Symbol("esdev DOM implementation");
const SHADOW_OPTIONS = Symbol("esdev DOM shadow root options");
const INTERNALS = Symbol("esdev DOM element internals");
const FORM_VALUE = Symbol("esdev DOM submission value");
const FORM_VALIDITY = Symbol("esdev DOM internals validity");
const STATES = Symbol("esdev DOM custom state set");
const FORM_STATE = Symbol("esdev DOM submission state");
const MANUAL_ASSIGNED = Symbol("esdev DOM manually assigned nodes");
const SLOT_PENDING = Symbol("esdev DOM pending slotchange");
const FORM_DISABLED = Symbol("esdev DOM last reported disabled state");
const INERT = Symbol("esdev DOM inert subtree");
const DIALOG_MODAL = Symbol("esdev DOM dialog modality");
const DIALOG_RETURN = Symbol("esdev DOM dialog return value");
const POPOVER_OPEN = Symbol("esdev DOM popover state");
const TEXTAREA_VALUE = Symbol("esdev DOM textarea value state");
const CUSTOM_VALIDITY = Symbol("esdev DOM custom validity");
const INPUT_VALUE = Symbol("esdev DOM input value state");
const INPUT_CHECKED = Symbol("esdev DOM input checked state");
const INPUT_INDETERMINATE = Symbol("esdev DOM input indeterminate state");
const INPUT_SELECTION_START = Symbol("esdev DOM input selection start");
const INPUT_SELECTION_END = Symbol("esdev DOM input selection end");
const INPUT_SELECTION_DIRECTION = Symbol("esdev DOM input selection direction");
const SHADOW_ROOT = Symbol("esdev DOM shadow root");
const COLLECTION = Symbol("esdev DOM live collection state");
const HTML_NAMESPACE = "http://www.w3.org/1999/xhtml";
const SVG_NAMESPACE = "http://www.w3.org/2000/svg";
const MATHML_NAMESPACE = "http://www.w3.org/1998/Math/MathML";
// The elements a shadow root may be attached to (HTML, "valid shadow host name").
const SHADOW_HOSTS = new Set([
  "article", "aside", "blockquote", "body", "div", "footer", "h1", "h2", "h3", "h4", "h5", "h6",
  "header", "main", "nav", "p", "section", "span",
]);
// Every element the modern HTML standard names. Legacy ones a browser still
// answers for — `marquee`, `frameset`, `xmp` — are deliberately absent: this
// DOM is the modern language, and `{ extends: "marquee" }` is not something to
// help a project do.
const HTML_ELEMENT_NAMES = new Set([
  "html", "head", "title", "base", "link", "meta", "style", "body", "article", "section",
  "nav", "aside", "h1", "h2", "h3", "h4", "h5", "h6", "hgroup", "header", "footer", "address",
  "p", "hr", "pre", "blockquote", "ol", "ul", "menu", "li", "dl", "dt", "dd", "figure",
  "figcaption", "main", "search", "div", "a", "em", "strong", "small", "s", "cite", "q", "dfn",
  "abbr", "ruby", "rt", "rp", "data", "time", "code", "var", "samp", "kbd", "sub", "sup", "i",
  "b", "u", "mark", "bdi", "bdo", "span", "br", "wbr", "ins", "del", "picture", "source",
  "img", "iframe", "embed", "object", "video", "audio", "track", "map", "area", "table",
  "caption", "colgroup", "col", "tbody", "thead", "tfoot", "tr", "td", "th", "form", "label",
  "input", "button", "select", "datalist", "optgroup", "option", "textarea", "output",
  "progress", "meter", "fieldset", "legend", "details", "summary", "dialog", "script",
  "noscript", "template", "slot", "canvas"
]);

const VOID = new Set(["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"]);

function domError(name, message) {
  return new DOMException(message, name);
}

// Web IDL constants: on the interface and its prototype, so `node.ELEMENT_NODE`
// reads as `Node.ELEMENT_NODE` does, and neither writable nor configurable.
function defineConstants(Interface, names) {
  for (const name of names) {
    const value = Interface[name];
    for (const target of [Interface, Interface.prototype]) {
      Object.defineProperty(target, name, { value, writable: false, enumerable: true, configurable: false });
    }
  }
}

// ASCII case changes, which is what the DOM specifies for names: `toLowerCase`
// would also fold `Ä` to `ä`, and a browser does not.
const asciiLowercase = (text) => text.replace(/[A-Z]+/g, (letters) => letters.toLowerCase());
const asciiUppercase = (text) => text.replace(/[a-z]+/g, (letters) => letters.toUpperCase());

// A document is an HTML document or an XML one, and names behave differently in
// each: `new Document()` and `createDocument()` make XML documents, where
// `createElement("DIV")` keeps its case.
function isHTMLDocument(document) {
  return document != null && slots(document)?.html === true;
}

// An attribute name as this element stores it. HTML elements in an HTML
// document lowercase it — `setAttribute("tabIndex", 0)` sets `tabindex` — and
// anything else does not, because in SVG and XML the case is the name.
function qualified(element, name) {
  name = String(name);
  return element.namespaceURI === HTML_NAMESPACE && isHTMLDocument(element.ownerDocument) ? asciiLowercase(name) : name;
}

// The DOM's name rules, as relaxed in 2025 and shipped by Chrome: a name is
// refused for the few characters that would break markup, not for failing the
// XML `Name` production.
const XML_NAMESPACE = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE = "http://www.w3.org/2000/xmlns/";
function isValidElementLocalName(name) {
  if (name.length === 0) return false;
  if (/^[A-Za-z]/.test(name)) return !/[\t\n\f\r \0/>]/.test(name);
  const [first, ...rest] = name;
  if (!(first === ":" || first === "_" || first.codePointAt(0) >= 0x80)) return false;
  return rest.every((character) => /[A-Za-z0-9\-.:_]/.test(character) || character.codePointAt(0) >= 0x80);
}
const isValidAttributeLocalName = (name) => name.length > 0 && !/[\t\n\f\r \0/=>]/.test(name);
const isValidNamespacePrefix = (name) => name.length > 0 && !/[\t\n\f\r \0/>]/.test(name);
const isValidDoctypeName = (name) => !/[\t\n\f\r \0>]/.test(name);

// "Validate and extract": a namespace and a qualified name become a namespace,
// prefix and local name, or an error. The split is the specification's strict
// one, so `a:b:c` is prefix `a` and local name `b`.
function validateAndExtract(namespace, qualifiedName, context) {
  namespace = namespace == null || namespace === "" ? null : String(namespace);
  qualifiedName = String(qualifiedName);
  let prefix = null;
  let localName = qualifiedName;
  if (qualifiedName.includes(":")) {
    const parts = qualifiedName.split(":");
    prefix = parts[0];
    localName = parts[1];
    if (!isValidNamespacePrefix(prefix)) throw new DOMException(`"${prefix}" is not a valid namespace prefix.`, "InvalidCharacterError");
  }
  const valid = context === "attribute" ? isValidAttributeLocalName(localName) : isValidElementLocalName(localName);
  if (!valid) throw new DOMException(`"${qualifiedName}" is not a valid ${context} name.`, "InvalidCharacterError");
  if (prefix !== null && namespace === null) throw new DOMException("A prefixed name needs a namespace.", "NamespaceError");
  if (prefix === "xml" && namespace !== XML_NAMESPACE) throw new DOMException("The xml prefix is reserved for the XML namespace.", "NamespaceError");
  if ((qualifiedName === "xmlns" || prefix === "xmlns") !== (namespace === XMLNS_NAMESPACE)) {
    throw new DOMException("xmlns names belong to the XMLNS namespace, and only they do.", "NamespaceError");
  }
  return { namespace, prefix, localName };
}

// The element's own attribute map, read from its slot rather than through the
// public `attributes` getter. A test that spies on `Element.prototype.attributes`
// — to assert that rendering does not read the DOM — must not see every internal
// attribute operation go through it; a browser's internals do not either.
function ownAttributes(element) {
  return element[NAMED_ATTRIBUTES];
}

function slots(node) {
  return node[SLOT];
}

function childIndex(node) {
  let index = 0;
  for (let sibling = node.previousSibling; sibling; sibling = sibling.previousSibling) index += 1;
  return index;
}

function descendants(node, visitor) {
  visitor(node);
  for (const attribute of slots(node).attributes ?? []) visitor(attribute);
  for (let child = node.firstChild; child; child = child.nextSibling) descendants(child, visitor);
}

// Across shadow boundaries: a host is an ancestor of what is in its shadow
// tree, so a host cannot be inserted into its own shadow root.
function isHostIncludingInclusiveAncestor(ancestor, node) {
  for (let current = node; current; current = current.parentNode ?? current.host ?? null) {
    if (current === ancestor) return true;
  }
  return false;
}

// A stable number per node, given on first use, for orders the specification
// leaves to the implementation as long as they are consistent.
const identities = new WeakMap();
let nextIdentity = 0;
function identity(node) {
  let id = identities.get(node);
  if (id === undefined) identities.set(node, id = nextIdentity++);
  return id;
}

// Whether `a` comes before `b` in tree order, for two nodes in the same tree.
function precedes(a, b) {
  const chain = (node) => { const nodes = []; for (; node; node = node.parentNode) nodes.unshift(node); return nodes; };
  const left = chain(a);
  const right = chain(b);
  let depth = 0;
  while (depth < left.length && depth < right.length && left[depth] === right[depth]) depth += 1;
  if (depth === left.length) return true;
  if (depth === right.length) return false;
  for (let sibling = left[depth].nextSibling; sibling; sibling = sibling.nextSibling) {
    if (sibling === right[depth]) return true;
  }
  return false;
}

function isInclusiveAncestor(ancestor, node) {
  for (let current = node; current; current = current.parentNode) {
    if (current === ancestor) return true;
  }
  return false;
}

function asNodes(value, document, NodeClass) {
  return value.map((item) => (item instanceof NodeClass ? item : document.createTextNode(String(item))));
}

// "Convert nodes into a node": one node as itself, several in a new fragment.
function convertNodes(nodes, document) {
  if (nodes.length === 1) return nodes[0];
  const fragment = document.createDocumentFragment();
  for (const node of nodes) fragment._preInsert(node, null);
  return fragment;
}

// Web IDL puts an interface's members on the prototype as **configurable**, and
// a test relies on it: `vi.spyOn(input, "checked", "set")` and every other stub
// redefines the property it is replacing, and a descriptor that forgot the flag
// answers `Cannot redefine property`. Enumerable too, as a browser has them.
// A symbol-keyed slot is this DOM's own bookkeeping and stays hidden and fixed.
function defineIdl(target, properties) {
  const described = {};
  for (const name of Reflect.ownKeys(properties)) {
    const descriptor = properties[name];
    if (typeof name === "symbol") {
      described[name] = descriptor;
      continue;
    }
    // An operation is writable as well as configurable — Web IDL says so, and a
    // test that replaces a method (`el.focus = spy`) needs it.
    const writable = typeof descriptor.value === "function" ? { writable: true } : {};
    described[name] = { configurable: true, enumerable: true, ...writable, ...descriptor };
  }
  Object.defineProperties(target, described);
  return target;
}

export function createTree(events = {}) {
  const { EventTarget = class {}, Event = class {}, MouseEvent = class {}, SubmitEvent = class {}, CommandEvent = class {}, ToggleEvent = Event } = events;
  const customConstruction = [];
  // Set by the custom-element registry, which is the only thing that knows
  // which class was defined under which name.
  let customLookup = null;
  // The modern flags. `SHOW_ENTITY_REFERENCE`, `SHOW_ENTITY` and
  // `SHOW_NOTATION` are marked legacy in the specification, for node types that
  // no DOM creates any more, and are left out.
  const NodeFilter = Object.freeze({
    FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3,
    SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 0x1, SHOW_ATTRIBUTE: 0x2, SHOW_TEXT: 0x4, SHOW_CDATA_SECTION: 0x8,
    SHOW_PROCESSING_INSTRUCTION: 0x40, SHOW_COMMENT: 0x80, SHOW_DOCUMENT: 0x100, SHOW_DOCUMENT_TYPE: 0x200,
    SHOW_DOCUMENT_FRAGMENT: 0x400,
  });
  class LiveCollection {
    constructor(root, filter) {
      Object.defineProperty(this, COLLECTION, { value: { root, filter, version: -1, values: [] } });
      return new Proxy(this, {
        get(target, property, receiver) {
          if (typeof property === "string" && /^(0|[1-9][0-9]*)$/.test(property)) return target._values()[Number(property)];
          if (typeof property === "string") {
            const named = target._namedProperty(property);
            if (named !== undefined) return named;
          }
          return Reflect.get(target, property, receiver);
        },
        has(target, property) {
          if (typeof property === "string" && /^(0|[1-9][0-9]*)$/.test(property)) return Number(property) < target._values().length;
          if (typeof property === "string" && target._namedProperty(property) !== undefined) return true;
          return Reflect.has(target, property);
        },
        ownKeys(target) {
          return [...target._values().keys()].map(String).concat(target._namedProperties(), Reflect.ownKeys(target));
        },
        getOwnPropertyDescriptor(target, property) {
          if (typeof property === "string" && /^(0|[1-9][0-9]*)$/.test(property)) {
            const value = target._values()[Number(property)];
            return value === undefined ? undefined : { configurable: true, enumerable: true, value, writable: false };
          }
          if (typeof property === "string") {
            const value = target._namedProperty(property);
            if (value !== undefined) return { configurable: true, enumerable: false, value, writable: false };
          }
          return Reflect.getOwnPropertyDescriptor(target, property);
        },
      });
    }
    _values() {
      const state = this[COLLECTION];
      // A static list — `querySelectorAll`, a mutation record — is a snapshot.
      if (state.root === null) return state.values;
      const document = state.root.ownerDocument ?? state.root;
      const version = slots(document).version;
      if (state.version !== version) {
        state.values = state.filter(state.root);
        state.version = version;
      }
      return state.values;
    }
    _namedProperties() { return []; }
    _namedProperty(name) { return undefined; }
    get length() { return this._values().length; }
    item(index) { return this._values()[index] ?? null; }
  }
  // Every list with an indexed getter iterates as an array does — Web IDL makes
  // `@@iterator` Array's own `values`, not a copy of it.
  LiveCollection.prototype[Symbol.iterator] = Array.prototype.values;

  class NodeList extends LiveCollection {}
  // `iterable<Node>`: the whole set, and each one Array's.
  iterableLike(NodeList);

  function iterableLike(List) {
    for (const name of ["entries", "keys", "values", "forEach"]) {
      Object.defineProperty(List.prototype, name, { value: Array.prototype[name], writable: true, enumerable: true, configurable: true });
    }
    Object.defineProperty(List.prototype, Symbol.iterator, { value: Array.prototype.values, writable: true, configurable: true });
  }

  function staticNodeList(values) {
    const list = new NodeList(null, null);
    list[COLLECTION].values = [...values];
    return list;
  }
  class HTMLCollection extends LiveCollection {
    _namedProperties() {
      const values = this._values();
      const names = [];
      const seen = new Set();
      for (const attribute of ["id", "name"]) {
        for (const element of values) {
          const name = element.getAttribute(attribute);
          if (name && !/^(0|[1-9][0-9]*)$/.test(name) && !seen.has(name)) { seen.add(name); names.push(name); }
        }
      }
      return names;
    }
    _namedProperty(name) {
      return this._values().find((element) => element.id === name || element.getAttribute("name") === name);
    }
    namedItem(name) {
      name = String(name);
      return this._namedProperty(name) ?? null;
    }
  }

  // The DOM's ordered set of tokens over one attribute: `classList`, and the
  // `relList`, `htmlFor`, `sandbox` and `sizes` of the elements that have them.
  // Its tokens are split on ASCII white space only — a no-break space is part
  // of a token — and an edit that leaves the set empty on an element without
  // the attribute does not create one.
  const ASCII_WHITESPACE = /[\t\n\f\r ]/;
  // A form's `elements`: its listed controls, where a name that more than one
  // control answers to is a RadioNodeList of all of them.
  class HTMLFormControlsCollection extends HTMLCollection {
    namedItem(name) {
      name = String(name);
      if (name === "") return null;
      const matches = this._values().filter((element) => element.id === name || element.getAttribute("name") === name);
      if (matches.length === 0) return null;
      if (matches.length === 1) return matches[0];
      const owner = this;
      return new RadioNodeList(this[COLLECTION].root, () => owner._values().filter((element) => element.id === name || element.getAttribute("name") === name));
    }
    _namedProperty(name) { return this.namedItem(name) ?? undefined; }
  }

  // The controls one name answers to, with the radio group's `value`: the
  // checked button's, and setting it checks the button that has it.
  class RadioNodeList extends NodeList {
    get value() {
      const checked = this._values().find((node) => node instanceof HTMLInputElement && node.type === "radio" && node.checked);
      if (!checked) return "";
      return checked.getAttribute("value") ?? "on";
    }
    set value(value) {
      value = String(value);
      const radio = this._values().find((node) => node instanceof HTMLInputElement && node.type === "radio"
        && (node.getAttribute("value") ?? "on") === value);
      if (radio) radio.checked = true;
    }
  }

  // A select's `options`: the collection that edits the list it reads.
  class HTMLOptionsCollection extends HTMLCollection {
    get length() { return this._values().length; }
    set length(value) { this[COLLECTION].root.length = value; }
    get selectedIndex() { return this[COLLECTION].root.selectedIndex; }
    set selectedIndex(value) { this[COLLECTION].root.selectedIndex = value; }
    add(element, before = null) { this[COLLECTION].root.add(element, before); }
    remove(index) { this[COLLECTION].root.remove(index); }
  }

  class DOMTokenList {
    constructor(element, attribute = "class", supported = null) {
      Object.defineProperty(this, ATTRS, { value: { element, attribute, supported } });
      return new Proxy(this, {
        get(target, property, receiver) {
          if (typeof property === "string" && /^(0|[1-9][0-9]*)$/.test(property)) return target._tokens()[Number(property)];
          return Reflect.get(target, property, receiver);
        },
        has(target, property) {
          if (typeof property === "string" && /^(0|[1-9][0-9]*)$/.test(property)) return Number(property) < target._tokens().length;
          return Reflect.has(target, property);
        },
      });
    }
    _tokens() {
      const { element, attribute } = this[ATTRS];
      const tokens = [];
      for (const token of (element.getAttribute(attribute) ?? "").split(/[\t\n\f\r ]+/)) {
        if (token && !tokens.includes(token)) tokens.push(token);
      }
      return tokens;
    }
    _update(tokens) {
      const { element, attribute } = this[ATTRS];
      if (!element.hasAttribute(attribute) && tokens.length === 0) return;
      element.setAttribute(attribute, tokens.join(" "));
    }
    _validate(token) {
      token = String(token);
      if (token === "") throw domError("SyntaxError", "The token must not be empty.");
      if (ASCII_WHITESPACE.test(token)) throw domError("InvalidCharacterError", "The token must not contain ASCII whitespace.");
      return token;
    }
    get length() { return this._tokens().length; }
    get value() { const { element, attribute } = this[ATTRS]; return element.getAttribute(attribute) ?? ""; }
    set value(value) { const { element, attribute } = this[ATTRS]; element.setAttribute(attribute, String(value)); }
    toString() { return this.value; }
    item(index) { return this._tokens()[toUnsignedLong(index)] ?? null; }
    contains(token) { return this._tokens().includes(String(token)); }
    add(...tokens) {
      tokens = tokens.map((token) => this._validate(token));
      const next = this._tokens();
      for (const token of tokens) if (!next.includes(token)) next.push(token);
      this._update(next);
    }
    remove(...tokens) {
      tokens = new Set(tokens.map((token) => this._validate(token)));
      this._update(this._tokens().filter((token) => !tokens.has(token)));
    }
    toggle(token, force) {
      token = this._validate(token);
      const tokens = this._tokens();
      if (tokens.includes(token)) {
        if (force === undefined || !force) {
          this._update(tokens.filter((each) => each !== token));
          return false;
        }
        return true;
      }
      if (force === undefined || force) {
        tokens.push(token);
        this._update(tokens);
        return true;
      }
      return false;
    }
    replace(token, replacement) {
      token = String(token);
      replacement = String(replacement);
      if (token === "" || replacement === "") throw domError("SyntaxError", "The token must not be empty.");
      if (ASCII_WHITESPACE.test(token) || ASCII_WHITESPACE.test(replacement)) {
        throw domError("InvalidCharacterError", "The token must not contain ASCII whitespace.");
      }
      const tokens = this._tokens();
      if (!tokens.includes(token)) return false;
      // The ordered set's replace: the first of either becomes the
      // replacement, and every other instance of either goes.
      const first = tokens.findIndex((each) => each === token || each === replacement);
      this._update(tokens.flatMap((each, index) =>
        index === first ? [replacement] : each === token || each === replacement ? [] : [each]));
      return true;
    }
    supports(token) {
      const { supported, attribute } = this[ATTRS];
      if (!supported) throw new TypeError(`The ${attribute} attribute has no supported tokens.`);
      return supported.has(String(token).toLowerCase());
    }
  }
  iterableLike(DOMTokenList);

  function datasetProperty(name) {
    if (!name.startsWith("data-")) return null;
    return name.slice(5).replace(/-([a-z])/g, (_, character) => character.toUpperCase());
  }

  function datasetAttribute(property) {
    property = String(property);
    if (/-[a-z]/.test(property)) return null;
    return `data-${property.replace(/[A-Z]/g, (character) => `-${character.toLowerCase()}`)}`;
  }

  class DOMStringMap {
    constructor(element) {
      Object.defineProperty(this, ATTRS, { value: element });
      return new Proxy(this, {
        get(target, property, receiver) {
          if (typeof property === "string") {
            const attribute = datasetAttribute(property);
            if (attribute && target[ATTRS].hasAttribute(attribute)) return target[ATTRS].getAttribute(attribute);
          }
          if (property === Symbol.toStringTag) return "DOMStringMap";
          return Reflect.get(target, property, receiver);
        },
        set(target, property, value, receiver) {
          if (typeof property !== "string") return Reflect.set(target, property, value, receiver);
          const attribute = datasetAttribute(property);
          if (!attribute) throw domError("SyntaxError", "Dataset property names must not contain a hyphen followed by a lowercase letter.");
          target[ATTRS].setAttribute(attribute, String(value));
          return true;
        },
        has(target, property) {
          if (typeof property === "string") {
            const attribute = datasetAttribute(property);
            if (attribute && target[ATTRS].hasAttribute(attribute)) return true;
          }
          return Reflect.has(target, property);
        },
        deleteProperty(target, property) {
          if (typeof property !== "string") return Reflect.deleteProperty(target, property);
          const attribute = datasetAttribute(property);
          if (!attribute) return true;
          target[ATTRS].removeAttribute(attribute);
          return true;
        },
        ownKeys(target) {
          return [...new Set([
            ...Reflect.ownKeys(target),
            ...Array.from(ownAttributes(target[ATTRS]), (attribute) => datasetProperty(attribute.name)).filter((property) => property !== null),
          ])];
        },
        getOwnPropertyDescriptor(target, property) {
          if (typeof property !== "string") return Reflect.getOwnPropertyDescriptor(target, property);
          const attribute = datasetAttribute(property);
          if (!attribute || !target[ATTRS].hasAttribute(attribute)) return undefined;
          return { configurable: true, enumerable: true, writable: true, value: target[ATTRS].getAttribute(attribute) };
        },
      });
    }
  }

  class Node extends EventTarget {
    static ELEMENT_NODE = 1;
    static ATTRIBUTE_NODE = 2;
    static TEXT_NODE = 3;
    static COMMENT_NODE = 8;
    static DOCUMENT_NODE = 9;
    static DOCUMENT_FRAGMENT_NODE = 11;
    static CDATA_SECTION_NODE = 4;
    static PROCESSING_INSTRUCTION_NODE = 7;
    static DOCUMENT_TYPE_NODE = 10;

    static DOCUMENT_POSITION_DISCONNECTED = 1;
    static DOCUMENT_POSITION_PRECEDING = 2;
    static DOCUMENT_POSITION_FOLLOWING = 4;
    static DOCUMENT_POSITION_CONTAINS = 8;
    static DOCUMENT_POSITION_CONTAINED_BY = 16;
    static DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC = 32;

    constructor(type, name, ownerDocument) {
      super();
      Object.defineProperty(this, SLOT, {
        value: { type, name, ownerDocument, parent: null, first: null, last: null, previous: null, next: null, childNodes: null },
      });
    }

    get nodeType() { return slots(this).type; }
    get nodeName() { return slots(this).name; }
    // Null for every node that holds no value of its own — an element, a
    // document, a fragment, a doctype — and setting it does nothing; text and
    // attributes override both.
    get nodeValue() { return null; }
    set nodeValue(_value) {}
    get ownerDocument() { return slots(this).ownerDocument; }
    get parentNode() { return slots(this).parent; }
    get firstChild() { return slots(this).first; }
    get lastChild() { return slots(this).last; }
    get previousSibling() { return slots(this).previous; }
    get nextSibling() { return slots(this).next; }
    get previousElementSibling() {
      for (let sibling = this.previousSibling; sibling; sibling = sibling.previousSibling) if (sibling instanceof Element) return sibling;
      return null;
    }
    get nextElementSibling() {
      for (let sibling = this.nextSibling; sibling; sibling = sibling.nextSibling) if (sibling instanceof Element) return sibling;
      return null;
    }
    get parentElement() { return this.parentNode instanceof Element ? this.parentNode : null; }
    get childNodes() {
      const state = slots(this);
      return state.childNodes ??= new NodeList(this, (root) => Array.from(root._esdevChildren()));
    }
    get isConnected() { return this.getRootNode({ composed: true }) instanceof Document; }

    *_esdevChildren() {
      for (let child = this.firstChild; child; child = child.nextSibling) yield child;
    }

    getRootNode(options = {}) {
      let root = this;
      while (root.parentNode || options.composed && root instanceof ShadowRoot) root = root.parentNode ?? root.host;
      return root;
    }

    _eventParent(event) { return this.parentNode; }

    hasChildNodes() { return this.firstChild !== null; }
    contains(other) { return other instanceof Node && isInclusiveAncestor(this, other); }
    hasAttributes() { return this instanceof Element && ownAttributes(this).length !== 0; }

    appendChild(node) {
      if (!(node instanceof Node)) throw new TypeError("appendChild expects a Node");
      this._preInsert(node, null);
      return node;
    }

    // A move that keeps state: no removing and re-inserting, so nothing is
    // disconnected and reconnected, no custom element reaction runs, and
    // whatever an element was holding — a control's value, a `<details>` being
    // open — it still holds. Both nodes must already be in this tree.
    moveBefore(node, child) {
      if (!(node instanceof Node)) throw new TypeError("moveBefore expects a Node");
      if (child !== null && child !== undefined && !(child instanceof Node)) {
        throw new TypeError("moveBefore expects a Node or null as the reference child");
      }
      const reference = child ?? null;
      if (isInclusiveAncestor(node, this)) {
        throw domError("HierarchyRequestError", "A node cannot be moved into one of its descendants.");
      }
      if (reference !== null && reference.parentNode !== this) {
        throw domError("NotFoundError", "The reference child is not a child of this node.");
      }
      // "Already in this tree" is the whole point: a move that would connect or
      // disconnect the node is an insertion, and `insertBefore` is that.
      if (node.parentNode === null || node.getRootNode() !== this.getRootNode()) {
        throw domError("HierarchyRequestError", "moveBefore only moves a node that is already in this tree.");
      }
      this._validateInsertion(node, reference);
      if (node === reference) return node;
      const from = node.parentNode;
      const state = slots(node);
      const previous = state.previous;
      const next = state.next;
      const index = childIndex(node);
      // The pointers are moved here rather than through insert and remove,
      // because those are where the reactions live and a move runs none.
      const leaving = slots(from);
      if (previous) slots(previous).next = next; else leaving.first = next;
      if (next) slots(next).previous = previous; else leaving.last = previous;
      (from.ownerDocument ?? from)._adjustRanges?.remove(from, node, index);
      (from.ownerDocument ?? from)._queueMutation?.({ type: "childList", target: from, addedNodes: [], removedNodes: [node], previousSibling: previous, nextSibling: next });
      const arriving = slots(this);
      const before = reference;
      const after = before ? slots(before).previous : arriving.last;
      state.parent = this;
      state.previous = after;
      state.next = before;
      if (after) slots(after).next = node; else arriving.first = node;
      if (before) slots(before).previous = node; else arriving.last = node;
      (this.ownerDocument ?? this)._adjustRanges?.insert(this, childIndex(node));
      (this.ownerDocument ?? this)._queueMutation?.({ type: "childList", target: this, addedNodes: [node], removedNodes: [], previousSibling: after, nextSibling: before });
      this._touch();
      from._touch();
      signalSlotChange(from instanceof Element ? from : null);
      signalSlotChange(this instanceof Element ? this : null);
      return node;
    }

    // `Node? child` is required: missing, or anything but a node or null, is a
    // TypeError before any tree check runs.
    insertBefore(node, child) {
      if (!(node instanceof Node)) throw new TypeError("insertBefore expects a Node");
      if (arguments.length < 2) throw new TypeError("insertBefore takes a reference child, or null");
      if (child !== null && child !== undefined && !(child instanceof Node)) throw new TypeError("insertBefore's reference child must be a Node or null");
      this._preInsert(node, child ?? null);
      return node;
    }

    // "Replace": the old child leaves and the new one arrives with observers
    // suppressed, and one record says both — even when a node replaces itself.
    replaceChild(node, child) {
      if (!(node instanceof Node)) throw new TypeError("replaceChild expects a Node");
      if (!(child instanceof Node)) throw new TypeError("replaceChild expects a Node to replace");
      return this._replace(node, child);
    }

    _replace(node, child) {
      this._validateInsertion(node, child, true);
      let reference = child.nextSibling;
      if (reference === node) reference = node.nextSibling;
      let previousSibling = child.previousSibling;
      if (previousSibling === node) previousSibling = node.previousSibling;
      // Adopting the new node first takes it out of wherever it was, with a
      // record of its own — so a node replacing its own sibling, or itself,
      // is seen leaving before the replacement happens.
      if (!(node instanceof DocumentFragment) && node.parentNode) node.parentNode._remove(node);
      const removedNodes = [];
      if (child.parentNode !== null) {
        removedNodes.push(child);
        this._remove(child, true);
      }
      const addedNodes = node instanceof DocumentFragment ? Array.from(node._esdevChildren()) : [node];
      this._insert(node, reference, true);
      (this.ownerDocument ?? this)._queueMutation?.({ type: "childList", target: this, addedNodes, removedNodes, previousSibling, nextSibling: reference });
      return child;
    }

    removeChild(child) {
      if (child.parentNode !== this) throw domError("NotFoundError", "The child is not a child of this node.");
      this._remove(child);
      return child;
    }

    remove() {
      // Through the internal primitive, not `removeChild`: a browser's
      // `remove()` is one observable operation, and anything watching
      // `removeChild` — a spy, a patch, an override — must not see a second.
      if (this.parentNode) this.parentNode._remove(this);
    }

    // The ChildNode and ParentNode methods "convert nodes into a node" — one
    // node, or a fragment holding all of them — and insert that once, so they
    // make one record. `before`, `after` and `replaceWith` find a viable
    // sibling first: one that is not itself among what is being inserted.
    before(...items) {
      const parent = this.parentNode;
      if (!parent) return;
      const nodes = asNodes(items, this.ownerDocument, Node);
      let viable = this.previousSibling;
      while (viable && nodes.includes(viable)) viable = viable.previousSibling;
      const node = convertNodes(nodes, this.ownerDocument);
      parent._preInsert(node, viable === null ? parent.firstChild : viable.nextSibling);
    }

    after(...items) {
      const parent = this.parentNode;
      if (!parent) return;
      const nodes = asNodes(items, this.ownerDocument, Node);
      let viable = this.nextSibling;
      while (viable && nodes.includes(viable)) viable = viable.nextSibling;
      parent._preInsert(convertNodes(nodes, this.ownerDocument), viable);
    }

    replaceWith(...items) {
      const parent = this.parentNode;
      if (!parent) return;
      const nodes = asNodes(items, this.ownerDocument, Node);
      let viable = this.nextSibling;
      while (viable && nodes.includes(viable)) viable = viable.nextSibling;
      const node = convertNodes(nodes, this.ownerDocument);
      if (this.parentNode === parent) parent._replace(node, this);
      else parent._preInsert(node, viable);
    }

    append(...items) { this._preInsert(convertNodes(asNodes(items, this.ownerDocument ?? this, Node), this.ownerDocument ?? this), null); }
    prepend(...items) { this._preInsert(convertNodes(asNodes(items, this.ownerDocument ?? this, Node), this.ownerDocument ?? this), this.firstChild); }
    replaceChildren(...items) {
      const node = convertNodes(asNodes(items, this.ownerDocument ?? this, Node), this.ownerDocument ?? this);
      this._validateInsertion(node, null);
      this._replaceAll(node);
    }

    // The spec's "replace all", as one operation rather than as a call to
    // `replaceChildren`: `innerHTML` is defined in terms of this, and a browser
    // makes no public call a patched prototype could see. Everything leaves and
    // arrives with observers suppressed, and one record says so.
    _replaceAll(node) {
      const removedNodes = Array.from(this._esdevChildren());
      const addedNodes = node === null || node === undefined ? []
        : node instanceof DocumentFragment ? Array.from(node._esdevChildren()) : [node];
      for (const child of removedNodes) this._remove(child, true);
      if (node) this._insert(node, null, true);
      if (addedNodes.length > 0 || removedNodes.length > 0) {
        (this.ownerDocument ?? this)._queueMutation?.({ type: "childList", target: this, addedNodes, removedNodes, previousSibling: null, nextSibling: null });
      }
    }

    // Internal inserts of several nodes, which a public call would have made
    // one operation.
    _insertMany(nodes, before) {
      if (nodes.length > 0) this._preInsert(convertNodes(nodes, this.ownerDocument ?? this), before);
    }

    _preInsert(node, before) {
      this._validateInsertion(node, before ?? null);
      let reference = before ?? null;
      if (reference === node) reference = node.nextSibling;
      this._insert(node, reference);
    }

    // "Ensure pre-insert validity", and with `replacing` "ensure replace
    // validity", step for step: `child` is the reference child for an insert
    // and the child being replaced for a replace.
    _validateInsertion(node, child, replacing = false) {
      if (!(this instanceof Document || this instanceof DocumentFragment || this instanceof Element)) {
        throw domError("HierarchyRequestError", "This node cannot have children.");
      }
      if (isHostIncludingInclusiveAncestor(node, this)) {
        throw domError("HierarchyRequestError", "A node cannot be inserted into one of its descendants.");
      }
      if (child !== null && child.parentNode !== this) {
        throw domError("NotFoundError", "The reference child is not a child of this node.");
      }
      if (!(node instanceof DocumentFragment || node instanceof DocumentType || node instanceof Element || node instanceof CharacterData)) {
        throw domError("HierarchyRequestError", "Only fragments, doctypes, elements and character data can be inserted.");
      }
      if (node instanceof Text && this instanceof Document) {
        throw domError("HierarchyRequestError", "A document cannot have text-node children.");
      }
      if (node instanceof DocumentType && !(this instanceof Document)) {
        throw domError("HierarchyRequestError", "Only a document can have a doctype.");
      }
      if (!(this instanceof Document)) return;
      const children = Array.from(this._esdevChildren());
      const others = replacing ? children.filter((each) => each !== child) : children;
      const hasElement = others.some((each) => each instanceof Element);
      const at = child === null ? -1 : children.indexOf(child);
      const doctypeFollows = at !== -1 && children.slice(at + 1).some((each) => each instanceof DocumentType);
      const elementPrecedes = at !== -1 && children.slice(0, at).some((each) => each instanceof Element);
      const beforeDoctype = !replacing && child instanceof DocumentType;
      const oneElement = () => {
        if (hasElement || beforeDoctype || doctypeFollows) {
          throw domError("HierarchyRequestError", "A document can have only one document element, after its doctype.");
        }
      };
      if (node instanceof DocumentFragment) {
        const incoming = Array.from(node._esdevChildren());
        const elements = incoming.filter((each) => each instanceof Element).length;
        if (elements > 1 || incoming.some((each) => each instanceof Text)) {
          throw domError("HierarchyRequestError", "A document can have only one element child, and no text.");
        }
        if (elements === 1) oneElement();
      } else if (node instanceof Element) {
        oneElement();
      } else if (node instanceof DocumentType) {
        const hasDoctype = others.some((each) => each instanceof DocumentType);
        if (hasDoctype || elementPrecedes || (!replacing && child === null && hasElement)) {
          throw domError("HierarchyRequestError", "A document can have only one doctype, before its document element.");
        }
      }
    }

    // "Insert": a fragment gives up its children in one step, with a record of
    // its own, and the parent gets one record for everything that arrived —
    // unless the caller is making the record itself (`suppress`).
    _insert(node, before, suppress = false) {
      const document = this instanceof Document ? this : this.ownerDocument;
      const candidates = node instanceof DocumentFragment ? Array.from(node._esdevChildren()) : [node];
      if (candidates.length === 0) return;
      if (node instanceof DocumentFragment) {
        for (const child of candidates) node._remove(child, true);
        (node.ownerDocument ?? node)._queueMutation?.({ type: "childList", target: node, addedNodes: [], removedNodes: candidates, previousSibling: null, nextSibling: null });
      }
      const previousSibling = before ? before.previousSibling : slots(this).last;
      for (const candidate of candidates) {
        if (candidate.ownerDocument !== document) document.adoptNode(candidate);
        if (candidate.parentNode) candidate.parentNode._remove(candidate);
        const target = slots(this);
        const next = before;
        const previous = next ? next.previousSibling : target.last;
        const state = slots(candidate);
        state.parent = this;
        state.previous = previous;
        state.next = next;
        if (previous) slots(previous).next = candidate; else target.first = candidate;
        if (next) slots(next).previous = candidate; else target.last = candidate;
        document._adjustRanges?.insert(this, childIndex(candidate));
        this._touch();
        signalSlotChange(this instanceof Element ? this : null);
      }
      if (!suppress) {
        document._queueMutation?.({ type: "childList", target: this, addedNodes: candidates, removedNodes: [], previousSibling, nextSibling: before ?? null });
      }
    }

    _remove(child, suppress = false) {
      child.ownerDocument?._activeElementRemoved?.(child);
      if (liveIterators.size > 0) iteratorsBeforeRemoval(child);
      const state = slots(child);
      const parent = slots(this);
      const previousSibling = state.previous;
      const nextSibling = state.next;
      (this.ownerDocument ?? this)._adjustRanges?.remove(this, child, childIndex(child));
      if (state.previous) slots(state.previous).next = state.next; else parent.first = state.next;
      if (state.next) slots(state.next).previous = state.previous; else parent.last = state.previous;
      state.parent = null;
      state.previous = null;
      state.next = null;
      this._touch();
      hideRemovedPopovers(this.ownerDocument ?? this, child);
      (this.ownerDocument ?? this)._keepObserving?.(this, child);
      if (!suppress) (this.ownerDocument ?? this)._queueMutation?.({ type: "childList", target: this, addedNodes: [], removedNodes: [child], previousSibling, nextSibling });
      signalSlotChange(this instanceof Element ? this : null);
    }

    _touch() { slots(this.ownerDocument ?? this).version += 1; }

    get textContent() {
      if (this instanceof Text || this instanceof Comment) return this.data;
      if (this instanceof Attr) return this.value;
      // A document and a doctype have no text content — not an empty string,
      // `null` — and assigning to one does nothing. Anything else would let
      // `document.textContent = ""` empty the document.
      if (this instanceof Document || this instanceof DocumentType) return null;
      if (this instanceof CharacterData) return this.data;
      // The descendant text content: Text nodes only, so neither a comment nor
      // a processing instruction contributes.
      let text = "";
      descendants(this, (node) => { if (node instanceof Text && node !== this) text += node.data; });
      return text;
    }

    set textContent(value) {
      if (this instanceof CharacterData) { this.data = value ?? ""; return; }
      if (this instanceof Attr) { this.value = value ?? ""; return; }
      if (this instanceof Document || this instanceof DocumentType) return;
      // "String replace all": one record, whatever was there. `DOMString?`
      // makes undefined null, so it clears rather than writing "undefined".
      value = value == null ? "" : String(value);
      this._replaceAll(value === "" ? null : (this.ownerDocument ?? this).createTextNode(value));
    }

    isSameNode(other) { return other === this; }

    // Equality is by kind, name and children, never by identity: two separately
    // created trees with the same shape are equal nodes.
    // The document's base URL: its first `<base href>`, resolved against the
    // document's URL, or that URL. A document with no URL of its own — made by
    // `createDocument`, `createHTMLDocument` or `new Document()` — falls back
    // to the base URL of the document that made it, as in a browser.
    get baseURI() {
      const document = this.ownerDocument ?? this;
      const fallback = document.URL === "about:blank" && currentDocument && currentDocument !== document
        ? currentDocument.baseURI
        : document.URL;
      const base = collect(document, (element) => element.localName === "base" && element.namespaceURI === HTML_NAMESPACE && element.hasAttribute("href"))[0];
      if (!base) return fallback;
      try {
        return new URL(base.getAttribute("href"), fallback).href;
      } catch {
        return fallback;
      }
    }
    isEqualNode(other) {
      // By type, then by what the specification lists for that type — not by
      // `nodeName`, which for an element depends on its document's kind.
      if (!(other instanceof Node) || other.nodeType !== this.nodeType) return false;
      if (this instanceof DocumentType && (other.name !== this.name || other.publicId !== this.publicId || other.systemId !== this.systemId)) return false;
      if (this instanceof Element) {
        if (other.namespaceURI !== this.namespaceURI || other.prefix !== this.prefix || other.localName !== this.localName) return false;
        if (ownAttributes(other).length !== ownAttributes(this).length) return false;
        for (const attribute of ownAttributes(this)) {
          const match = other.getAttributeNS(attribute.namespaceURI, attribute.localName);
          if (match === null || match !== attribute.value) return false;
        }
      }
      if (this instanceof Attr && (other.namespaceURI !== this.namespaceURI || other.localName !== this.localName || other.value !== this.value)) return false;
      if (this instanceof CharacterData && other.data !== this.data) return false;
      if (this instanceof ProcessingInstruction && other.target !== this.target) return false;
      const ours = Array.from(this._esdevChildren());
      const theirs = Array.from(other._esdevChildren?.() ?? []);
      return ours.length === theirs.length && ours.every((child, index) => child.isEqualNode(theirs[index]));
    }

    // Tree order, as the specification defines it: the comparison is made
    // against the common inclusive ancestor, so a node reports its own
    // descendants as CONTAINED_BY and FOLLOWING, not merely as later.
    // The specification's algorithm: attributes are placed by their owner
    // element, trees are node trees (a shadow root is a root, not a way up to
    // its host), and two nodes in different trees are ordered by their roots —
    // arbitrarily, but the same way from either side.
    compareDocumentPosition(other) {
      if (!(other instanceof Node)) throw new TypeError("compareDocumentPosition expects a Node");
      if (other === this) return 0;
      let node1 = other;
      let node2 = this;
      let attr1 = null;
      let attr2 = null;
      if (node1 instanceof Attr) { attr1 = node1; node1 = attr1.ownerElement; }
      if (node2 instanceof Attr) {
        attr2 = node2;
        node2 = attr2.ownerElement;
        if (attr1 !== null && node1 !== null && node2 === node1) {
          for (const attribute of slots(node2).attributes) {
            if (attribute === attr1) return Node.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC | Node.DOCUMENT_POSITION_PRECEDING;
            if (attribute === attr2) return Node.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC | Node.DOCUMENT_POSITION_FOLLOWING;
          }
        }
      }
      const rootOf = (node) => { while (node.parentNode) node = node.parentNode; return node; };
      if (node1 === null || node2 === null || rootOf(node1) !== rootOf(node2)) {
        const first = identity(rootOf(node1 ?? attr1)) < identity(rootOf(node2 ?? attr2));
        return Node.DOCUMENT_POSITION_DISCONNECTED | Node.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC
          | (first ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING);
      }
      if ((attr1 === null && node1 !== node2 && isInclusiveAncestor(node1, node2)) || (node1 === node2 && attr2 !== null)) {
        return Node.DOCUMENT_POSITION_CONTAINS | Node.DOCUMENT_POSITION_PRECEDING;
      }
      if ((attr2 === null && node1 !== node2 && isInclusiveAncestor(node2, node1)) || (node1 === node2 && attr1 !== null)) {
        return Node.DOCUMENT_POSITION_CONTAINED_BY | Node.DOCUMENT_POSITION_FOLLOWING;
      }
      return precedes(node1, node2) ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING;
    }

    // Contiguous text nodes become one and empty ones go, which is what a
    // framework's diffing assumptions and `wholeText` both rely on.
    normalize() {
      for (const child of Array.from(this._esdevChildren())) {
        // The list was snapshotted, so a child merged into an earlier one is
        // already gone by the time the loop reaches it.
        if (child.parentNode !== this) continue;
        if (!(child instanceof Text)) { child.normalize(); continue; }
        if (child.data.length === 0) { this._remove(child); continue; }
        let next = child.nextSibling;
        while (next instanceof Text) {
          const following = next.nextSibling;
          child.data += next.data;
          this._remove(next);
          next = following;
        }
      }
    }

    cloneNode(deep = false) {
      const document = this.ownerDocument ?? this;
      let clone;
      if (this instanceof Document) {
        clone = new (this instanceof HTMLDocument ? HTMLDocument : this instanceof XMLDocument ? XMLDocument : Document)();
        slots(clone).contentType = slots(this).contentType;
        slots(clone).url = slots(this).url;
      }
      else if (this instanceof DocumentFragment) clone = document.createDocumentFragment();
      else if (this instanceof Element) {
        const qualifiedName = this.prefix ? `${this.prefix}:${this.localName}` : this.localName;
        // The is value is part of what the element *is*, so a clone of a
        // customized built-in is one too, and upgrades like one.
        const is = isValueOf(this);
        clone = document.createElementNS(this.namespaceURI, qualifiedName, is === null ? undefined : { is });
        // Copied as they are — namespace, prefix, local name and value — not
        // re-validated through `setAttributeNS`, which would refuse a
        // null-namespace name with a colon in it, like `v-on:click`.
        for (const attribute of ownAttributes(this)) {
          appendAttribute(clone, new Attr(attribute.localName, attribute.value, document, attribute.namespaceURI, attribute.prefix));
        }
      } else if (this instanceof CDATASection) clone = new CDATASection(this.data, document);
      else if (this instanceof Text) clone = document.createTextNode(this.data);
      else if (this instanceof Comment) clone = document.createComment(this.data);
      else if (this instanceof ProcessingInstruction) clone = document.createProcessingInstruction(this.target, this.data);
      else if (this instanceof DocumentType) clone = new DocumentType(this.name, this.publicId, this.systemId, document);
      else throw domError("NotSupportedError", "This node cannot be cloned.");
      if (deep) {
        const source = this instanceof HTMLTemplateElement ? this.content : this;
        const target = clone instanceof HTMLTemplateElement ? clone.content : clone;
        for (const child of source._esdevChildren()) target._insert(child.cloneNode(true), null);
        // A shadow root comes along only when it said it could: `clonable`.
        const shadow = this[SHADOW_ROOT];
        if (shadow?.clonable) {
          const copy = clone.attachShadow({
            mode: shadow.mode,
            delegatesFocus: shadow.delegatesFocus,
            clonable: true,
            serializable: shadow.serializable,
            slotAssignment: shadow.slotAssignment,
          });
          for (const child of shadow._esdevChildren()) copy._insert(child.cloneNode(true), null);
        }
      }
      return clone;
    }
  }

  defineConstants(Node, ["ELEMENT_NODE", "ATTRIBUTE_NODE", "TEXT_NODE", "CDATA_SECTION_NODE", "PROCESSING_INSTRUCTION_NODE",
    "COMMENT_NODE", "DOCUMENT_NODE", "DOCUMENT_TYPE_NODE", "DOCUMENT_FRAGMENT_NODE", "DOCUMENT_POSITION_DISCONNECTED",
    "DOCUMENT_POSITION_PRECEDING", "DOCUMENT_POSITION_FOLLOWING", "DOCUMENT_POSITION_CONTAINS",
    "DOCUMENT_POSITION_CONTAINED_BY", "DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC"]);

  class CharacterData extends Node {
    constructor(type, name, data, ownerDocument) {
      super(type, name, ownerDocument);
      Object.defineProperty(this, DATA, { value: String(data), writable: true });
    }
    get data() { return this[DATA]; }
    set data(value) { this.replaceData(0, this.length, value === null ? "" : String(value)); }
    get nodeValue() { return this.data; }
    set nodeValue(value) { this.data = String(value ?? ""); }
    get length() { return this[DATA].length; }

    // Every edit is the specification's "replace data": one mutation record, and
    // live ranges inside the node moved the way the edit moved the text. Offsets
    // are UTF-16 code units, which is what a JavaScript string counts in.
    replaceData(offset, count, data) {
      offset = toUnsignedLong(offset);
      count = toUnsignedLong(count);
      data = String(data);
      const oldValue = this[DATA];
      if (offset > oldValue.length) throw new DOMException("The offset is past the end of the data.", "IndexSizeError");
      count = Math.min(count, oldValue.length - offset);
      this.ownerDocument?._queueMutation?.({ type: "characterData", target: this, oldValue });
      this[DATA] = oldValue.slice(0, offset) + data + oldValue.slice(offset + count);
      this.ownerDocument?._adjustRanges?.replaceData(this, offset, count, data.length);
    }
    substringData(offset, count) {
      offset = toUnsignedLong(offset);
      count = toUnsignedLong(count);
      if (offset > this.length) throw new DOMException("The offset is past the end of the data.", "IndexSizeError");
      return this[DATA].slice(offset, offset + count);
    }
    appendData(data) { this.replaceData(this.length, 0, String(data)); }
    insertData(offset, data) { this.replaceData(offset, 0, String(data)); }
    deleteData(offset, count) { this.replaceData(offset, count, ""); }
  }

  // Web IDL's `unsigned long`: modulo 2^32, so `-1` is 4294967295 and an offset
  // past the end, not a count from it.
  const toUnsignedLong = (value) => {
    const number = Number(value);
    return Number.isFinite(number) ? Math.trunc(number) >>> 0 : 0;
  };

  // `new Text()`, `new Comment()` and `new DocumentFragment()` take no document
  // in Web IDL: they belong to the current global's associated document, which
  // the window installs here. Without it they had no `ownerDocument` at all,
  // and the first `appendChild` into a tree failed on adoption.
  let currentDocument = null;

  function setCurrentDocument(document) {
    currentDocument = document;
    return document;
  }

  class Text extends CharacterData {
    constructor(data = "", ownerDocument = currentDocument) { super(Node.TEXT_NODE, "#text", data, ownerDocument); }

    splitText(offset) {
      offset = toUnsignedLong(offset);
      const length = this.length;
      if (offset > length) throw new DOMException("The offset is past the end of the data.", "IndexSizeError");
      const tail = new this.constructor(this.substringData(offset, length - offset), this.ownerDocument);
      const parent = this.parentNode;
      // Boundaries past the split go with the tail before the data is cut, or
      // cutting it would pull them back to the split point.
      this.ownerDocument?._adjustRanges?.splitText(this, tail, offset);
      // Chrome records the cut before the insertion, where the specification
      // inserts first; the records are what a test observes, so Chrome's order.
      this.replaceData(offset, length - offset, "");
      if (parent) {
        parent.insertBefore(tail, this.nextSibling);
        this.ownerDocument?._adjustRanges?.afterSplit(parent, childIndex(this));
      }
      return tail;
    }

    // The text of this node and every contiguous Text sibling either side.
    get wholeText() {
      let first = this;
      while (first.previousSibling instanceof Text) first = first.previousSibling;
      let text = "";
      for (let at = first; at instanceof Text; at = at.nextSibling) text += at.data;
      return text;
    }
  }

  class Comment extends CharacterData {
    constructor(data = "", ownerDocument = currentDocument) { super(Node.COMMENT_NODE, "#comment", data, ownerDocument); }
  }

  // HTML documents never contain CDATA sections, so `createCDATASection` refuses
  // in one. The interface is still exposed: code that branches on
  // `node instanceof CDATASection` should find a class, not a ReferenceError.
  class CDATASection extends Text {
    constructor(data, ownerDocument) {
      super(data, ownerDocument);
      slots(this).type = Node.CDATA_SECTION_NODE;
      slots(this).name = "#cdata-section";
    }
  }

  class ProcessingInstruction extends CharacterData {
    constructor(target, data, ownerDocument) {
      super(Node.PROCESSING_INSTRUCTION_NODE, String(target), data, ownerDocument);
    }
    get target() { return slots(this).name; }
  }

  class DocumentType extends Node {
    constructor(name, publicId, systemId, ownerDocument) {
      super(Node.DOCUMENT_TYPE_NODE, String(name), ownerDocument);
      defineIdl(this, {
        name: { value: String(name), enumerable: true },
        publicId: { value: String(publicId ?? ""), enumerable: true },
        systemId: { value: String(systemId ?? ""), enumerable: true },
      });
    }
    get nodeValue() { return null; }
    set nodeValue(_value) {}
    get textContent() { return null; }
    set textContent(_value) {}
  }

  class Attr extends Node {
    // `name` is the local name when a prefix is given, and otherwise the whole
    // qualified name, split at its first colon only if it has a namespace.
    constructor(name, value, ownerDocument, namespaceURI = null, prefix = undefined) {
      namespaceURI = namespaceURI == null || namespaceURI === "" ? null : String(namespaceURI);
      if (prefix === undefined) {
        const separator = name.indexOf(":");
        prefix = namespaceURI === null || separator === -1 ? null : name.slice(0, separator);
        if (prefix !== null) name = name.slice(separator + 1);
      }
      const qualifiedName = prefix === null ? name : `${prefix}:${name}`;
      super(Node.ATTRIBUTE_NODE, qualifiedName, ownerDocument);
      this.name = qualifiedName;
      slots(this).value = String(value);
      this.ownerElement = null;
      this.namespaceURI = namespaceURI;
      this.prefix = prefix;
      this.localName = name;
    }
    // "Set an existing attribute value": on an attribute an element holds, a
    // change like any other — a mutation record, the change steps and a custom
    // element's `attributeChangedCallback`.
    get value() { return slots(this).value; }
    set value(value) {
      value = String(value);
      if (this.ownerElement) changeAttribute(this.ownerElement, this, value);
      else slots(this).value = value;
    }
    get nodeValue() { return this.value; }
    set nodeValue(value) { this.value = String(value ?? ""); }
  }

  class NamedNodeMap {
    constructor(element) {
      Object.defineProperty(this, ATTRS, { value: element });
      return new Proxy(this, {
        get(target, property, receiver) {
          if (typeof property === "string" && /^(0|[1-9][0-9]*)$/.test(property)) return target._list()[Number(property)];
          return Reflect.get(target, property, receiver);
        },
      });
    }
    _list() { return slots(this[ATTRS]).attributes; }
    get length() { return this._list().length; }
    item(index) { return this._list()[index] ?? null; }
    // "Get an attribute by name": lowercased for an HTML element in an HTML
    // document, then matched against the qualified name.
    getNamedItem(name) {
      name = qualified(this[ATTRS], name);
      return this._list().find((attribute) => attribute.name === name) ?? null;
    }
    getNamedItemNS(namespaceURI, localName) {
      namespaceURI = namespaceURI == null || namespaceURI === "" ? null : String(namespaceURI);
      localName = String(localName);
      return this._list().find((attribute) => attribute.namespaceURI === namespaceURI && attribute.localName === localName) ?? null;
    }
    setNamedItem(attribute) { return setAttributeNode(this[ATTRS], attribute); }
    setNamedItemNS(attribute) { return setAttributeNode(this[ATTRS], attribute); }
    removeNamedItem(name) {
      const attribute = this.getNamedItem(name);
      if (!attribute) throw domError("NotFoundError", "No such attribute.");
      removeAttribute(this[ATTRS], attribute);
      return attribute;
    }
    removeNamedItemNS(namespaceURI, localName) {
      const attribute = this.getNamedItemNS(namespaceURI, localName);
      if (!attribute) throw domError("NotFoundError", "No such attribute.");
      removeAttribute(this[ATTRS], attribute);
      return attribute;
    }
  }
  NamedNodeMap.prototype[Symbol.iterator] = Array.prototype.values;

  // The attribute core. Every way an attribute changes — `setAttribute`, the
  // namespaced pair, the node methods, `attributes.setNamedItem`, `attr.value`
  // — is one of four primitives, and each ends in "handle attribute changes".
  let attributeReaction = null;
  function setAttributeReaction(reaction) { attributeReaction = reaction; }

  function handleAttributeChanges(element, attribute, oldValue, value, slotBefore) {
    element._touch();
    element.ownerDocument?._queueMutation?.({
      type: "attributes", target: element,
      attributeName: attribute.localName, attributeNamespace: attribute.namespaceURI, oldValue,
    });
    attributeChanged(element, attribute.localName, attribute.namespaceURI, oldValue, value);
    if (attribute.namespaceURI === null) {
      if (attribute.localName === "disabled") notifyDisabled(element);
      if (attribute.localName === "slot" || attribute.localName === "name") signalReassignment(element, slotBefore);
    }
    // Last: a custom element's callback sees the change complete.
    attributeReaction?.(element, attribute.localName, attribute.namespaceURI, oldValue, value);
  }
  // A node that moves between slots signals the one it left and then the one it
  // joined, so which one it is in is captured before the change.
  function slotBefore(element, attribute) {
    return attribute.namespaceURI === null && (attribute.localName === "slot" || attribute.localName === "name")
      ? assignedSlotFor(element) : null;
  }
  function changeAttribute(element, attribute, value) {
    const before = slotBefore(element, attribute);
    const oldValue = slots(attribute).value;
    slots(attribute).value = value;
    handleAttributeChanges(element, attribute, oldValue, value, before);
  }
  function appendAttribute(element, attribute) {
    const before = slotBefore(element, attribute);
    slots(element).attributes.push(attribute);
    attribute.ownerElement = element;
    // Setting an attribute adopts it into the element's document.
    if (element.ownerDocument) slots(attribute).ownerDocument = element.ownerDocument;
    handleAttributeChanges(element, attribute, null, attribute.value, before);
  }
  function removeAttribute(element, attribute) {
    const before = slotBefore(element, attribute);
    const list = slots(element).attributes;
    list.splice(list.indexOf(attribute), 1);
    attribute.ownerElement = null;
    handleAttributeChanges(element, attribute, attribute.value, null, before);
  }
  function replaceAttribute(element, previous, attribute) {
    const before = slotBefore(element, previous);
    const list = slots(element).attributes;
    list[list.indexOf(previous)] = attribute;
    attribute.ownerElement = element;
    previous.ownerElement = null;
    if (element.ownerDocument) slots(attribute).ownerDocument = element.ownerDocument;
    handleAttributeChanges(element, previous, previous.value, attribute.value, before);
  }
  // "Set an attribute", as `setAttributeNode` and `setNamedItem` do: matched by
  // namespace and local name, and refused if another element holds it.
  function setAttributeNode(element, attribute) {
    if (!(attribute instanceof Attr)) throw new TypeError("setAttributeNode expects an Attr");
    if (attribute.ownerElement !== null && attribute.ownerElement !== element) {
      throw domError("InUseAttributeError", "The attribute is already in use.");
    }
    const previous = ownAttributes(element).getNamedItemNS(attribute.namespaceURI, attribute.localName);
    if (previous === attribute) return attribute;
    if (previous) replaceAttribute(element, previous, attribute);
    else appendAttribute(element, attribute);
    return previous;
  }

  class Element extends Node {
    // `name` is the local name: a prefix is only ever given by
    // `createElementNS`, which sets it afterwards.
    constructor(name, ownerDocument, namespaceURI = HTML_NAMESPACE) {
      super(Node.ELEMENT_NODE, name, ownerDocument);
      this.namespaceURI = namespaceURI;
      this.prefix = null;
      this.localName = name;
      slots(this).attributes = [];
      slots(this).children = null;
      Object.defineProperty(this, NAMED_ATTRIBUTES, { value: new NamedNodeMap(this) });
      Object.defineProperty(this, CLASS_LIST, { value: new DOMTokenList(this) });
      Object.defineProperty(this, DATASET, { value: new DOMStringMap(this) });
    }
    get attributes() { return this[NAMED_ATTRIBUTES]; }
    // The qualified name, uppercased only for an HTML element in an HTML
    // document — so it follows the element if it is adopted into an XML one.
    get tagName() {
      const name = this.prefix === null ? this.localName : `${this.prefix}:${this.localName}`;
      return this.namespaceURI === HTML_NAMESPACE && isHTMLDocument(this.ownerDocument) ? asciiUppercase(name) : name;
    }
    get nodeName() { return this.tagName; }
    getAttribute(name) { return ownAttributes(this).getNamedItem(qualified(this, name))?.value ?? null; }
    getAttributeNames() { return Array.from(ownAttributes(this), (attribute) => attribute.name); }
    getAttributeNode(name) { return ownAttributes(this).getNamedItem(qualified(this, name)); }
    hasAttribute(name) { return this.getAttributeNode(name) !== null; }
    toggleAttribute(name, force) {
      if (!isValidAttributeLocalName(String(name))) throw domError("InvalidCharacterError", `"${name}" is not a valid attribute name.`);
      name = qualified(this, name);
      const present = this.hasAttribute(name);
      if (force === undefined ? !present : Boolean(force)) {
        if (!present) this.setAttribute(name, "");
        return true;
      }
      if (present) this.removeAttribute(name);
      return false;
    }
    getAttributeNS(namespaceURI, localName) { return this.getAttributeNodeNS(namespaceURI, localName)?.value ?? null; }
    getAttributeNodeNS(namespaceURI, localName) { return ownAttributes(this).getNamedItemNS(namespaceURI, localName); }
    hasAttributeNS(namespaceURI, localName) { return this.getAttributeNodeNS(namespaceURI, localName) !== null; }
    setAttribute(name, value) {
      if (!isValidAttributeLocalName(String(name))) throw domError("InvalidCharacterError", `"${name}" is not a valid attribute name.`);
      name = qualified(this, name);
      value = String(value);
      const attribute = ownAttributes(this).getNamedItem(name);
      if (attribute) changeAttribute(this, attribute, value);
      else appendAttribute(this, new Attr(name, value, this.ownerDocument));
    }
    // "Set an attribute value": an attribute that exists keeps its prefix and
    // changes its value; only a new one takes the given prefix.
    setAttributeNS(namespaceURI, qualifiedName, value) {
      const { namespace, prefix, localName } = validateAndExtract(namespaceURI, qualifiedName, "attribute");
      value = String(value);
      const attribute = ownAttributes(this).getNamedItemNS(namespace, localName);
      if (attribute) changeAttribute(this, attribute, value);
      else appendAttribute(this, new Attr(localName, value, this.ownerDocument, namespace, prefix));
    }
    setAttributeNode(attribute) { return setAttributeNode(this, attribute); }
    setAttributeNodeNS(attribute) { return setAttributeNode(this, attribute); }
    removeAttribute(name) {
      const attribute = ownAttributes(this).getNamedItem(name);
      if (attribute) removeAttribute(this, attribute);
    }
    removeAttributeNS(namespaceURI, localName) {
      const attribute = this.getAttributeNodeNS(namespaceURI, localName);
      if (attribute) removeAttribute(this, attribute);
    }
    removeAttributeNode(attribute) {
      if (!slots(this).attributes.includes(attribute)) throw domError("NotFoundError", "The attribute is not owned by this element.");
      removeAttribute(this, attribute);
      return attribute;
    }
    get id() { return this.getAttribute("id") ?? ""; }
    set id(value) { this.setAttribute("id", value); }
    get className() { return this.getAttribute("class") ?? ""; }
    set className(value) { this.setAttribute("class", value); }
    get classList() { return this[CLASS_LIST]; }
    set classList(value) { this[CLASS_LIST].value = value; }
    get dataset() { return this[DATASET]; }
    get children() {
      const state = slots(this);
      return state.children ??= new HTMLCollection(this, (root) => Array.from(root._esdevChildren()).filter((node) => node instanceof Element));
    }
    get firstElementChild() { return this.children.item(0); }
    get lastElementChild() { return this.children.item(this.children.length - 1); }
    get childElementCount() { return this.children.length; }
    getElementsByTagName(name) { return elementsByQualifiedName(this, String(name)); }
    getElementsByTagNameNS(namespace, localName) { return elementsByNamespace(this, namespace, localName); }
    getElementsByClassName(names) {
      const expected = String(names).split(/[\t\n\f\r ]+/).filter(Boolean);
      return new HTMLCollection(this, (root) => collect(root, (element) => {
        const classes = new Set((element.getAttribute("class") ?? "").split(/[\t\n\f\r ]+/).filter(Boolean));
        return expected.every((name) => classes.has(name));
      }));
    }
  }

  // Reflection is table-driven: the attribute spelling, value kind and
  // coercion live in one place instead of diverging across hand-written
  // accessors. These are the common cross-element attributes; element-specific
  // entries are installed below on the relevant subclass only.
  class HTMLElement extends Element {
    constructor(name, ownerDocument) {
      const context = customConstruction.at(-1);
      if (context && name === undefined && ownerDocument === undefined) {
        super(context.name, context.document);
        return context.element;
      }
      if (name === undefined || ownerDocument === undefined) {
        // `new SomeElement()` from script: the element takes the name its class
        // was defined under, which is what the registry knows.
        const defined = customLookup?.(new.target);
        if (!defined) throw new TypeError("Illegal constructor");
        super(defined.name, defined.document);
        // A class defined with `{ extends: "button" }` constructs a `button`
        // that *is* the definition, not an element named after it.
        if (defined.is !== undefined) slots(this).isValue = defined.is;
        return;
      }
      super(name, ownerDocument);
    }
    // "Fire a synthetic pointer event named click": what the click does is
    // the activation behaviour dispatch finds, not this method — so
    // `dispatchEvent(new MouseEvent("click"))` does the same thing, as in a
    // browser. A disabled form control ignores it, and a click inside its own
    // click is dropped.
    click() {
      if (isFormControl(this) && isDisabled(this)) return;
      const state = slots(this);
      if (state.clickInProgress) return;
      state.clickInProgress = true;
      try {
        this.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, composed: true }));
      } finally {
        state.clickInProgress = false;
      }
    }
  }

  // Namespace-specific classes are observable browser API, even when this
  // layout-free DOM has no SVG or MathML rendering behaviour of its own. SVG
  // gives every element name its own interface over a handful of shared bases,
  // and a renderer reads that: `<g>` is an `SVGGElement`, not a bare
  // `SVGElement`. The table below is Chrome's, element for element.
  class SVGElement extends Element {}
  class SVGGraphicsElement extends SVGElement {}
  class SVGGeometryElement extends SVGGraphicsElement {}
  class SVGTextContentElement extends SVGGraphicsElement {}
  class SVGTextPositioningElement extends SVGTextContentElement {}
  class SVGGradientElement extends SVGElement {}
  class SVGComponentTransferFunctionElement extends SVGElement {}
  class SVGAnimationElement extends SVGElement {}
  class MathMLElement extends Element {}

  const SVG_INTERFACES = {
    SVGElement,
    SVGGraphicsElement,
    SVGGeometryElement,
    SVGTextContentElement,
    SVGTextPositioningElement,
    SVGGradientElement,
    SVGComponentTransferFunctionElement,
    SVGAnimationElement,
  };
  // Local name to interface, grouped by the base the interface extends. The
  // leaf classes are generated rather than declared one by one, because nothing
  // about them differs but their name and their base.
  const SVG_ELEMENT_CLASSES = { __proto__: null };
  for (const [base, table] of [
    [SVGGraphicsElement, {
      a: "SVGAElement", defs: "SVGDefsElement", foreignObject: "SVGForeignObjectElement",
      g: "SVGGElement", image: "SVGImageElement", svg: "SVGSVGElement",
      switch: "SVGSwitchElement", symbol: "SVGSymbolElement", use: "SVGUseElement",
    }],
    [SVGGeometryElement, {
      circle: "SVGCircleElement", ellipse: "SVGEllipseElement", line: "SVGLineElement",
      path: "SVGPathElement", polygon: "SVGPolygonElement", polyline: "SVGPolylineElement",
      rect: "SVGRectElement",
    }],
    [SVGTextPositioningElement, { text: "SVGTextElement", tspan: "SVGTSpanElement" }],
    [SVGTextContentElement, { textPath: "SVGTextPathElement" }],
    [SVGGradientElement, {
      linearGradient: "SVGLinearGradientElement", radialGradient: "SVGRadialGradientElement",
    }],
    [SVGComponentTransferFunctionElement, {
      feFuncA: "SVGFEFuncAElement", feFuncB: "SVGFEFuncBElement",
      feFuncG: "SVGFEFuncGElement", feFuncR: "SVGFEFuncRElement",
    }],
    [SVGAnimationElement, {
      animate: "SVGAnimateElement", animateMotion: "SVGAnimateMotionElement",
      animateTransform: "SVGAnimateTransformElement", mpath: "SVGMPathElement",
      set: "SVGSetElement",
    }],
    [SVGElement, {
      clipPath: "SVGClipPathElement", desc: "SVGDescElement", feBlend: "SVGFEBlendElement",
      feColorMatrix: "SVGFEColorMatrixElement", feComponentTransfer: "SVGFEComponentTransferElement",
      feComposite: "SVGFECompositeElement", feConvolveMatrix: "SVGFEConvolveMatrixElement",
      feDiffuseLighting: "SVGFEDiffuseLightingElement", feDisplacementMap: "SVGFEDisplacementMapElement",
      feDistantLight: "SVGFEDistantLightElement", feDropShadow: "SVGFEDropShadowElement",
      feFlood: "SVGFEFloodElement", feGaussianBlur: "SVGFEGaussianBlurElement",
      feImage: "SVGFEImageElement", feMerge: "SVGFEMergeElement", feMergeNode: "SVGFEMergeNodeElement",
      feMorphology: "SVGFEMorphologyElement", feOffset: "SVGFEOffsetElement",
      fePointLight: "SVGFEPointLightElement", feSpecularLighting: "SVGFESpecularLightingElement",
      feSpotLight: "SVGFESpotLightElement", feTile: "SVGFETileElement",
      feTurbulence: "SVGFETurbulenceElement", filter: "SVGFilterElement",
      marker: "SVGMarkerElement", mask: "SVGMaskElement", metadata: "SVGMetadataElement",
      pattern: "SVGPatternElement", script: "SVGScriptElement", stop: "SVGStopElement",
      style: "SVGStyleElement", title: "SVGTitleElement", view: "SVGViewElement",
    }],
  ]) {
    for (const [element, name] of Object.entries(table)) {
      // The computed key names the class, so `constructor.name` and the
      // `Symbol.toStringTag` taken from it read as the interface, not as "".
      SVG_INTERFACES[name] ??= { [name]: class extends base {} }[name];
      SVG_ELEMENT_CLASSES[element] = SVG_INTERFACES[name];
    }
  }
  const { SVGSVGElement } = SVG_INTERFACES;

  class HTMLInputElement extends HTMLElement {
    constructor(name, ownerDocument) {
      super(name, ownerDocument);
      this[INPUT_VALUE] = null; this[INPUT_CHECKED] = null; this[INPUT_INDETERMINATE] = false;
      this[INPUT_SELECTION_START] = null; this[INPUT_SELECTION_END] = null; this[INPUT_SELECTION_DIRECTION] = "none";
    }
    // Every input has activation behaviour, even one whose type does nothing
    // with it: an input inside a clickable ancestor is what a click activates.
    _esdevActivation() {
      const input = this;
      const type = input.type;
      if (type === "checkbox") {
        let checked;
        let indeterminate;
        return {
          pre() {
            checked = input.checked;
            indeterminate = input.indeterminate;
            input.checked = !checked;
            input.indeterminate = false;
          },
          canceled() { input.checked = checked; input.indeterminate = indeterminate; },
          activate() { if (input.isConnected) fireInputAndChange(input); },
        };
      }
      if (type === "radio") {
        let checked;
        let previous;
        return {
          pre() {
            checked = input.checked;
            previous = checked ? null : radioGroup(input).find((other) => other !== input && other.checked) ?? null;
            input.checked = true;
          },
          canceled() {
            if (checked) return;
            input.checked = false;
            if (previous) previous.checked = true;
          },
          activate() { if (input.isConnected && !checked) fireInputAndChange(input); },
        };
      }
      if (type === "submit" || type === "image") {
        return { activate() { if (!isDisabled(input) && input.form) submitForm(input.form, input); } };
      }
      if (type === "reset") return { activate() { if (!isDisabled(input) && input.form?.isConnected) input.form.reset(); } };
      return {};
    }
  }

  // The events a checkbox or radio fires once a click has changed it.
  function fireInputAndChange(input) {
    input.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
  }

  // The radio buttons one checked button unchecks: same name, same form owner,
  // same tree.
  function radioGroup(input) {
    const name = input.name;
    if (!name) return [input];
    const owner = formOwner(input);
    const root = input.getRootNode();
    const scope = root instanceof Document || root instanceof ShadowRoot ? root : input.ownerDocument;
    return collect(scope, (element) => element instanceof HTMLInputElement && element.type === "radio"
      && element.name === name && formOwner(element) === owner);
  }

  // "Submit a form from a submitter": nothing for a form that is not in a
  // document, as in a browser.
  function submitForm(form, submitter) {
    if (!form.isConnected) return;
    if (!form.noValidate && !submitter?.formNoValidate && !form.checkValidity()) return;
    form.dispatchEvent(new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter }));
  }

  // A radio button group holds at most one checked button, and the invariant
  // belongs to checkedness itself rather than to `click()`: setting `checked`
  // directly has to uncheck the others, which is what a form serializer sees.
  function unsetOtherRadios(input) {
    if (input.type !== "radio") return;
    const name = input.name;
    if (!name) return;
    const owner = formOwner(input);
    const root = input.getRootNode();
    const scope = root instanceof Document || root instanceof ShadowRoot ? root : input.ownerDocument;
    for (const other of collect(scope, (element) => element instanceof HTMLInputElement)) {
      if (other === input || other.type !== "radio" || other.name !== name) continue;
      if (formOwner(other) !== owner) continue;
      other[INPUT_CHECKED] = false;
    }
  }

  // `command` and `commandfor`: the button's activation behaviour dispatches a
  // CommandEvent at the element it names and performs the built-in command.
  function runCommand(button) {
    const id = button.getAttribute("commandfor");
    if (id === null) return;
    const root = button.getRootNode();
    const target = root?.getElementById?.(id) ?? button.ownerDocument.getElementById(id);
    if (!target) return;
    const command = (button.getAttribute("command") ?? "").trim();
    const event = new CommandEvent("command", { bubbles: false, cancelable: true, source: button, command });
    if (!target.dispatchEvent(event)) return;
    const named = command.toLowerCase();
    if (named === "show-modal") target.showModal?.();
    else if (named === "close") target.close?.();
    else if (named === "request-close") target.requestClose?.();
    else if (named === "show-popover") target.showPopover?.({ source: button });
    else if (named === "hide-popover") target.hidePopover?.();
    else if (named === "toggle-popover") target.togglePopover?.({ source: button });
  }

  class HTMLButtonElement extends HTMLElement {
    _esdevActivation() {
      const button = this;
      return {
        activate() {
          if (isDisabled(button)) return;
          runCommand(button);
          if (button.type === "submit" && button.form) submitForm(button.form, button);
          if (button.type === "reset" && button.form?.isConnected) button.form.reset();
        },
      };
    }
  }

  // `close` and `toggle` are fired from a queued task, not from the call that
  // caused them — which is observable: neither has happened yet when the
  // function that opened or closed the thing returns.
  function queueElementTask(callback) {
    setTimeout(callback, 0);
  }

  // `beforetoggle` is synchronous, and only opening can be cancelled.
  function fireBeforeToggle(element, oldState, newState) {
    const event = new ToggleEvent("beforetoggle", { oldState, newState, cancelable: newState === "open" });
    return element.dispatchEvent(event);
  }

  // One pending `toggle` per element: a second change before it fires replaces
  // it, keeping the state it started from, so opening and closing in one task
  // reports `closed` → `closed`, once — and in its new place among the others.
  // Chrome does this for all three of popover, dialog and `<details>`.
  const PENDING_TOGGLE = Symbol("pendingToggle");
  function queueToggle(element, oldState, newState, source = null) {
    const task = { oldState: element[PENDING_TOGGLE]?.oldState ?? oldState, newState, source };
    element[PENDING_TOGGLE] = task;
    queueElementTask(() => {
      if (element[PENDING_TOGGLE] !== task) return;
      element[PENDING_TOGGLE] = null;
      element.dispatchEvent(new ToggleEvent("toggle", task));
    });
  }

  // The specification's "attribute change steps", run after every change to an
  // attribute however it was made.
  function attributeChanged(element, localName, namespace, oldValue, value) {
    if (namespace !== null) return;
    if (element instanceof HTMLDetailsElement) detailsAttributeChanged(element, localName, oldValue, value);
    // A popover that becomes another kind, or none, is no longer shown.
    if (localName === "popover" && element[POPOVER_OPEN] && popoverKindOf(oldValue) !== popoverKindOf(value)) hidePopover(element, true);
  }

  // A `<details>` fires `toggle` whenever its `open` attribute appears or goes
  // — by script, by attribute, attached or not — and never `beforetoggle`.
  // Opening one in a `name` group closes the others in the same tree.
  function detailsAttributeChanged(details, localName, oldValue, value) {
    if (localName !== "open" || (oldValue === null) === (value === null)) return;
    queueToggle(details, oldValue === null ? "closed" : "open", value === null ? "closed" : "open");
    const group = details.getAttribute("name");
    if (value === null || !group) return;
    for (const other of collect(details.getRootNode(), (element) => element instanceof HTMLDetailsElement)) {
      if (other !== details && other.getAttribute("name") === group && other.hasAttribute("open")) other.removeAttribute("open");
    }
  }

  class HTMLDetailsElement extends HTMLElement {}

  // A dialog's *state* needs no rendering: what is open, what it returned, and
  // which events that produced. There is no top layer and no backdrop here, so
  // `showModal` differs from `show` in the modal flag and in nothing visual.
  class HTMLDialogElement extends HTMLElement {
    // Showing asks first — a cancelable `beforetoggle` — and closing announces
    // itself; each queues a `toggle`, and closing a `close` after it. Setting
    // the `open` attribute directly does neither, as in Chrome.
    show() {
      if (this.open) return;
      if (!fireBeforeToggle(this, "closed", "open") || this.open) return;
      this.setAttribute("open", "");
      this[DIALOG_MODAL] = false;
      queueToggle(this, "closed", "open");
    }
    showModal() {
      if (this.open) {
        throw domError("InvalidStateError", "This dialog is already open.");
      }
      if (!this.isConnected) {
        throw domError("InvalidStateError", "A dialog must be in the document to be shown modally.");
      }
      if (!fireBeforeToggle(this, "closed", "open") || this.open) return;
      this.setAttribute("open", "");
      this[DIALOG_MODAL] = true;
      queueToggle(this, "closed", "open");
    }
    close(returnValue) {
      if (!this.open) return;
      fireBeforeToggle(this, "open", "closed");
      if (!this.open) return;
      if (returnValue !== undefined) this.returnValue = String(returnValue);
      this.removeAttribute("open");
      this[DIALOG_MODAL] = false;
      queueToggle(this, "open", "closed");
      queueElementTask(() => this.dispatchEvent(new Event("close")));
    }
    requestClose(returnValue) {
      if (!this.open) return;
      const event = new Event("cancel", { cancelable: true });
      if (!this.dispatchEvent(event)) return;
      this.close(returnValue);
    }
    get returnValue() { return this[DIALOG_RETURN] ?? ""; }
    set returnValue(value) { this[DIALOG_RETURN] = String(value); }
    _esdevIsModal() { return this[DIALOG_MODAL] === true && this.open; }
  }
  class HTMLDivElement extends HTMLElement {}
  class HTMLCanvasElement extends HTMLElement {}
  class HTMLAnchorElement extends HTMLElement {
    _esdevActivation() { return hyperlinkActivation(this); }
  }

  // Following a hyperlink: only an element with an `href`, in the document
  // that has a location, and only as far as the location — nothing navigates.
  function hyperlinkActivation(element) {
    if (!element.hasAttribute("href")) return null;
    return {
      activate() {
        const location = element.ownerDocument?.location;
        if (!location || element.hasAttribute("download")) return;
        try {
          location.assign(new URL(element.getAttribute("href"), element.baseURI).href);
        } catch {
          // An href that is not a URL goes nowhere.
        }
      },
    };
  }
  class HTMLProgressElement extends HTMLElement {
    get value() {
      const value = Number(this.getAttribute("value"));
      return Number.isFinite(value) && value >= 0 ? value : 0;
    }
    set value(value) { this.setAttribute("value", String(Number(value))); }
    get max() {
      const value = Number(this.getAttribute("max"));
      return Number.isFinite(value) && value > 0 ? value : 1;
    }
    set max(value) { this.setAttribute("max", String(Number(value))); }
  }
  // The table family. `rows` is in the specification's order rather than tree
  // order: head first, then the bodies, then the foot, wherever the markup put
  // them — a `<tfoot>` written before a `<tbody>` still comes last.
  // A function, not a `#private` method: a customized built-in's constructor
  // returns the element it upgrades, and private members cannot be installed
  // on one object twice — `class extends HTMLTableElement` threw on define.
  function tableSections(table, name) {
    return Array.from(table._esdevChildren()).filter((child) => child.localName === name);
  }
  class HTMLTableElement extends HTMLElement {
    get caption() { return tableSections(this, "caption")[0] ?? null; }
    get tHead() { return tableSections(this, "thead")[0] ?? null; }
    get tFoot() { return tableSections(this, "tfoot")[0] ?? null; }
    get tBodies() {
      return new HTMLCollection(this, (root) => Array.from(root._esdevChildren()).filter((child) => child.localName === "tbody"));
    }
    get rows() {
      return new HTMLCollection(this, (root) => {
        const rows = (parent) => Array.from(parent._esdevChildren()).filter((child) => child instanceof HTMLTableRowElement);
        const sections = Array.from(root._esdevChildren());
        return [
          ...sections.filter((child) => child.localName === "thead").flatMap(rows),
          ...rows(root),
          ...sections.filter((child) => child.localName === "tbody").flatMap(rows),
          ...sections.filter((child) => child.localName === "tfoot").flatMap(rows),
        ];
      });
    }
  }

  class HTMLTableSectionElement extends HTMLElement {
    get rows() {
      return new HTMLCollection(this, (root) => Array.from(root._esdevChildren()).filter((child) => child instanceof HTMLTableRowElement));
    }
  }

  class HTMLTableRowElement extends HTMLElement {
    get cells() {
      return new HTMLCollection(this, (root) => Array.from(root._esdevChildren()).filter((child) => child instanceof HTMLTableCellElement));
    }
    get rowIndex() {
      // Walked rather than `closest("table")`: the tree must not depend on the
      // selector engine having been installed over it.
      let table = this.parentElement;
      while (table && !(table instanceof HTMLTableElement)) table = table.parentElement;
      return table ? Array.from(table.rows).indexOf(this) : -1;
    }
    get sectionRowIndex() {
      const parent = this.parentElement;
      return parent instanceof HTMLTableSectionElement || parent instanceof HTMLTableElement
        ? Array.from(parent.rows).indexOf(this)
        : -1;
    }
  }

  class HTMLTableCellElement extends HTMLElement {
    get cellIndex() {
      const row = this.parentElement;
      return row instanceof HTMLTableRowElement ? Array.from(row.cells).indexOf(this) : -1;
    }
  }

  class HTMLStyleElement extends HTMLElement {}
  class HTMLTableCaptionElement extends HTMLElement {}
  class HTMLTableColElement extends HTMLElement {}

  function isSubmitter(control) {
    return (control instanceof HTMLButtonElement || control instanceof HTMLInputElement) && control.type === "submit";
  }

  // A form-associated custom element declares itself with a static field, so no
  // registry lookup is needed: the constructor is on the element already.
  function isFormAssociated(element) {
    return element instanceof HTMLElement && element.constructor?.formAssociated === true && isDefined(element);
  }

  // What a control contributes to its form's entry list, or null for one that
  // contributes nothing. Built-in controls are handled by FormData itself; this
  // is the custom-element half.
  function formSubmissionValue(element) {
    if (!isFormAssociated(element) || isDisabled(element)) return null;
    const name = element.getAttribute("name");
    const value = element[FORM_VALUE];
    if (!name || value === undefined || value === null) return null;
    return { name, value };
  }

  function formOwner(control) {
    const id = control.getAttribute("form");
    if (id !== null) return Array.from(control.ownerDocument.getElementsByTagName("form")).find((form) => form.id === id) ?? null;
    for (let parent = control.parentElement; parent; parent = parent.parentElement) if (parent instanceof HTMLFormElement) return parent;
    return null;
  }

  // The elements `click()` ignores while disabled: HTML's form controls, and a
  // form-associated custom element.
  const FORM_CONTROLS = new Set(["button", "fieldset", "input", "object", "output", "select", "textarea"]);
  function isFormControl(element) {
    return (element.namespaceURI === HTML_NAMESPACE && FORM_CONTROLS.has(element.localName)) || isFormAssociated(element);
  }

  function isDisabled(control) {
    if (control.disabled) return true;
    // A custom element has no `disabled` property unless it wrote one, and its
    // disabled state comes from the attribute, as the specification says.
    if (control instanceof Element && control.hasAttribute("disabled") && isFormAssociated(control)) return true;
    for (let parent = control.parentElement; parent; parent = parent.parentElement) {
      if (parent instanceof HTMLFieldSetElement || parent instanceof HTMLOptGroupElement) {
        if (parent.disabled) return true;
      }
    }
    return false;
  }

  // The "listed elements" a form or fieldset gathers. An image button is one,
  // but a form's `elements` leaves it out, as the specification says.
  const LISTED = new Set(["button", "fieldset", "input", "object", "output", "select", "textarea"]);
  const isListed = (element) => (element.namespaceURI === HTML_NAMESPACE && LISTED.has(element.localName)) || isFormAssociated(element);

  class HTMLFormElement extends HTMLElement {
    // [SameObject]: one live collection for the form's life.
    get elements() {
      const state = slots(this);
      return state.formElements ??= new HTMLFormControlsCollection(this, (form) => collect(form.getRootNode(), (element) =>
        isListed(element) && !(element instanceof HTMLInputElement && element.type === "image") && formOwner(element) === form));
    }
    reset() {
      const event = new Event("reset", { bubbles: true, cancelable: true });
      if (!this.dispatchEvent(event)) return;
      for (const control of this.elements) {
        // Only the callback: the submission value is the element's own state,
        // and clearing it is what its `formResetCallback` is for. Verified
        // against Chrome, which keeps the value across a reset.
        if (isFormAssociated(control)) control.formResetCallback?.();
        if (control instanceof HTMLSelectElement) for (const option of control.options) option[SELECTED] = null;
        if (control instanceof HTMLTextAreaElement) control[TEXTAREA_VALUE] = null;
        if (control instanceof HTMLInputElement) { control[INPUT_VALUE] = null; control[INPUT_CHECKED] = null; }
      }
    }
    checkValidity() {
      return Array.from(this.elements, (control) => (control[INTERNALS] ?? control).checkValidity?.() ?? true).every(Boolean);
    }
    reportValidity() { return this.checkValidity(); }
    requestSubmit(submitter = null) {
      if (submitter !== null && (!isSubmitter(submitter) || submitter.form !== this)) throw new TypeError("requestSubmit submitter must be a submit button belonging to this form");
      submitter ??= Array.from(this.elements).find(isSubmitter) ?? null;
      if (!this.noValidate && !submitter?.formNoValidate && !this.checkValidity()) return;
      this.dispatchEvent(new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter }));
    }
    submit() {}
  }

  class HTMLOptionElement extends HTMLElement {
    constructor(name, ownerDocument) { super(name, ownerDocument); this[SELECTED] = null; }
    get defaultSelected() { return this.hasAttribute("selected"); }
    set defaultSelected(value) { if (value) this.setAttribute("selected", ""); else this.removeAttribute("selected"); }
    get selected() { return this[SELECTED] ?? this.defaultSelected; }
    set selected(value) {
      this[SELECTED] = Boolean(value);
      if (value) {
        for (let parent = this.parentElement; parent; parent = parent.parentElement) {
          if (parent instanceof HTMLSelectElement) {
            if (!parent.multiple) for (const option of parent.options) if (option !== this) option[SELECTED] = false;
            break;
          }
        }
      }
    }
    get value() { return this.getAttribute("value") ?? this.textContent; }
    set value(value) { this.setAttribute("value", String(value)); }
    get index() {
      for (let parent = this.parentElement; parent; parent = parent.parentElement) {
        if (parent instanceof HTMLSelectElement) return Array.from(parent.options).indexOf(this);
      }
      return -1;
    }
  }

  class HTMLSelectElement extends HTMLElement {
    // Not a reflection of anything: `type` says which kind of select this is,
    // and a framework reads it to decide whether one value or many are in play.
    get type() { return this.multiple ? "select-multiple" : "select-one"; }
    // [SameObject]: the one live collection of the select's options.
    get options() {
      const state = slots(this);
      return state.options ??= new HTMLOptionsCollection(this, (root) => collect(root, (element) => element instanceof HTMLOptionElement));
    }
    get length() { return this.options.length; }
    set length(value) {
      value = Math.max(0, Math.trunc(Number(value) || 0));
      while (this.options.length > value) {
        const last = this.options.item(this.options.length - 1);
        last.parentNode._remove(last);
      }
      while (this.options.length < value) this._insert(this.ownerDocument.createElement("option"), null);
    }
    get selectedIndex() {
      const options = Array.from(this.options);
      const selected = options.findIndex((option) => option.selected);
      // A single-select initially selects its first option, but an explicit
      // selectedIndex = -1 or unmatched value must remain an empty selection.
      // The option selectedness flags distinguish that dirty state from an
      // untouched option list.
      return selected >= 0 || this.multiple || !options.every((option) => option[SELECTED] === null)
        ? selected
        : options.length ? 0 : -1;
    }
    set selectedIndex(index) {
      index = Math.trunc(Number(index));
      for (const [at, option] of Array.from(this.options).entries()) option[SELECTED] = at === index;
    }
    get value() { const option = this.options.item(this.selectedIndex); return option?.value ?? ""; }
    set value(value) {
      const option = Array.from(this.options).find((candidate) => candidate.value === String(value));
      if (option) this.selectedIndex = option.index; else this.selectedIndex = -1;
    }
    get selectedOptions() {
      return new HTMLCollection(this, (root) => {
        const options = collect(root, (element) => element instanceof HTMLOptionElement);
        const chosen = options.filter((option) => option.selected);
        return chosen.length || this.multiple || !options.every((option) => option[SELECTED] === null)
          ? chosen
          : options.slice(0, 1);
      });
    }
    add(item, before = null) {
      if (!(item instanceof HTMLOptionElement)) throw new TypeError("select.add expects an option");
      if (typeof before === "number") before = this.options.item(before);
      if (before !== null && before.parentNode !== this) throw domError("NotFoundError", "The reference option is not in this select.");
      this._preInsert(item, before ?? null);
    }
    remove(index) {
      const option = this.options.item(Number(index));
      option?.parentNode?._remove(option);
    }
  }

  class HTMLTextAreaElement extends HTMLElement {
    constructor(name, ownerDocument) {
      super(name, ownerDocument);
      this[TEXTAREA_VALUE] = null;
      this[INPUT_SELECTION_START] = null; this[INPUT_SELECTION_END] = null; this[INPUT_SELECTION_DIRECTION] = "none";
    }
    get defaultValue() { return this.textContent; }
    set defaultValue(value) { this.textContent = String(value); if (this[TEXTAREA_VALUE] === null) this[TEXTAREA_VALUE] = null; }
    get value() { return this[TEXTAREA_VALUE] ?? this.defaultValue; }
    set value(value) {
      this[TEXTAREA_VALUE] = String(value);
      // Setting the value moves the cursor to the end, as it does for <input>.
      const end = this[TEXTAREA_VALUE].length;
      this[INPUT_SELECTION_START] = end; this[INPUT_SELECTION_END] = end; this[INPUT_SELECTION_DIRECTION] = "none";
    }
    get textLength() { return this.value.length; }
  }

  class HTMLFieldSetElement extends HTMLElement {
    // A fieldset's controls are the listed elements it contains, which is not
    // the same question a form asks: a form follows the form owner, so a
    // control can belong to a form it is nowhere near.
    get elements() {
      const state = slots(this);
      return state.fieldsetElements ??= new HTMLCollection(this, (fieldset) => collect(fieldset, isListed));
    }
  }
  class HTMLOptGroupElement extends HTMLElement {}

  // `[SameObject] readonly attribute ValidityState validity`: the object is the
  // same on every read and its flags are computed when they are asked for. A
  // fresh frozen record each time is neither, and `instanceof ValidityState`
  // fails on it.
  const VALIDITY_BRAND = Symbol("esdev DOM validity brand");
  const VALIDITY_FLAGS = [
    "badInput", "customError", "patternMismatch", "rangeOverflow", "rangeUnderflow",
    "stepMismatch", "tooLong", "tooShort", "typeMismatch", "valueMissing", "valid",
  ];

  class ValidityState {
    constructor(control, brand) {
      // The interface has no constructor in Web IDL, so script cannot make one.
      if (brand !== VALIDITY_BRAND) throw new TypeError("Illegal constructor");
      Object.defineProperty(this, VALIDITY_CONTROL, { value: control });
    }
  }

  for (const flag of VALIDITY_FLAGS) {
    Object.defineProperty(ValidityState.prototype, flag, {
      get() { return validityFor(this[VALIDITY_CONTROL])[flag]; },
      enumerable: true,
      configurable: true,
    });
  }

  // Setlike, and the backing store `:state()` reads.
  class CustomStateSet {
    constructor(brand) {
      if (brand !== VALIDITY_BRAND) throw new TypeError("Illegal constructor");
      Object.defineProperty(this, STATES, { value: new Set() });
    }
    get size() { return this[STATES].size; }
    add(state) { this[STATES].add(String(state)); return this; }
    delete(state) { return this[STATES].delete(String(state)); }
    has(state) { return this[STATES].has(String(state)); }
    clear() { this[STATES].clear(); }
    forEach(callback, thisArg) { for (const state of this[STATES]) callback.call(thisArg, state, state, this); }
    keys() { return this[STATES].keys(); }
    values() { return this[STATES].values(); }
    entries() { return this[STATES].entries(); }
    [Symbol.iterator]() { return this[STATES][Symbol.iterator](); }
  }

  const FORM_ONLY = "This element is not a form-associated custom element.";

  // The validity of a control, whether it is a built-in one or a custom element
  // that keeps its validity in its internals, for `:valid` to ask about.
  function controlValidity(element) {
    if (isFormAssociated(element)) return element[INTERNALS]?.validity ?? null;
    return element.validity ?? null;
  }

  // The states an element's internals declared, for `:state()` to match on.
  function customStates(element) {
    return element[INTERNALS]?.states?.[STATES] ?? null;
  }

  class ElementInternals {
    constructor(element, brand) {
      if (brand !== VALIDITY_BRAND) throw new TypeError("Illegal constructor");
      Object.defineProperty(this, INTERNALS, { value: element });
      Object.defineProperty(this, STATES, { value: new CustomStateSet(VALIDITY_BRAND) });
    }
    // Unlike `element.shadowRoot`, this reaches a closed root: the element's
    // own implementation is the one party entitled to it.
    get shadowRoot() { return this[INTERNALS][SHADOW_ROOT] ?? null; }
    get states() { return this[STATES]; }
    #element() {
      const element = this[INTERNALS];
      if (!isFormAssociated(element)) throw domError("NotSupportedError", FORM_ONLY);
      return element;
    }
    get form() { return formOwner(this.#element()); }
    get labels() {
      const element = this.#element();
      return new HTMLCollection(element.ownerDocument, (root) => collect(root, (node) => node instanceof HTMLLabelElement && node.control === element));
    }
    get willValidate() { return !isDisabled(this.#element()); }
    get validity() {
      const element = this.#element();
      element[VALIDITY] ??= new ValidityState(element, VALIDITY_BRAND);
      return element[VALIDITY];
    }
    get validationMessage() { return this.#element()[FORM_VALIDITY]?.message ?? ""; }
    // `state` is kept for `formStateRestoreCallback`, which nothing in a test
    // realm triggers: there is no session history to restore from.
    setFormValue(value, state = undefined) {
      const element = this.#element();
      element[FORM_VALUE] = value ?? null;
      element[FORM_STATE] = state;
    }
    // The flags are the element's validity wholesale: a custom element decides
    // its own constraints, so nothing is computed from its attributes.
    setValidity(flags = {}, message = "", anchor = null) {
      const element = this.#element();
      const failing = Object.entries(flags).filter(([name, set]) => name !== "valid" && set).map(([name]) => name);
      if (failing.length > 0 && !String(message)) throw new TypeError("setValidity needs a message when a flag is set");
      element[FORM_VALIDITY] = failing.length === 0 ? null : { flags: Object.fromEntries(failing.map((name) => [name, true])), message: String(message), anchor };
    }
    checkValidity() {
      const element = this.#element();
      if (!this.willValidate || this.validity.valid) return true;
      element.dispatchEvent(new Event("invalid", { cancelable: true }));
      return false;
    }
    reportValidity() { return this.checkValidity(); }
  }

  function validityFor(control) {
    // A form-associated custom element has exactly the flags it set on itself.
    if (isFormAssociated(control)) {
      const state = control[FORM_VALIDITY];
      return Object.freeze({
        badInput: false, customError: false, patternMismatch: false, rangeOverflow: false, rangeUnderflow: false,
        stepMismatch: false, tooLong: false, tooShort: false, typeMismatch: false, valueMissing: false,
        ...(state?.flags ?? {}),
        valid: !state,
      });
    }
    return builtInValidityFor(control);
  }

  function builtInValidityFor(control) {
    const value = control.value ?? "";
    const required = control.required && (control instanceof HTMLSelectElement ? control.selectedIndex < 0 || value === "" : value === "");
    const typeMismatch = control instanceof HTMLInputElement && value !== "" && (
      control.type === "email" && !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value)
      || control.type === "url" && (() => { try { new URL(value); return false; } catch { return true; } })()
    );
    let patternMismatch = false;
    if (control instanceof HTMLInputElement && value !== "" && control.pattern) {
      try { patternMismatch = !(new RegExp(`^(?:${control.pattern})$`, "u")).test(value); } catch {}
    }
    const number = Number(value);
    const rangeUnderflow = control instanceof HTMLInputElement && control.type === "number" && value !== "" && control.min !== "" && Number.isFinite(number) && number < Number(control.min);
    const rangeOverflow = control instanceof HTMLInputElement && control.type === "number" && value !== "" && control.max !== "" && Number.isFinite(number) && number > Number(control.max);
    const tooShort = control.minLength >= 0 && value !== "" && value.length < control.minLength;
    const tooLong = control.maxLength >= 0 && value.length > control.maxLength;
    const customError = Boolean(control[CUSTOM_VALIDITY]);
    return Object.freeze({
      badInput: false, customError, patternMismatch, rangeOverflow, rangeUnderflow,
      stepMismatch: false, tooLong, tooShort, typeMismatch, valid: !(required || typeMismatch || patternMismatch || rangeUnderflow || rangeOverflow || tooShort || tooLong || customError),
      valueMissing: required,
    });
  }

  function installValidation(Class) {
    defineIdl(Class.prototype, {
      willValidate: { get() { return !isDisabled(this); } },
      validity: { get() {
        this[VALIDITY] ??= new ValidityState(this, VALIDITY_BRAND);
        return this[VALIDITY];
      } },
      validationMessage: { get() { return this.validity.valid ? "" : this[CUSTOM_VALIDITY] || "Constraints not satisfied"; } },
      setCustomValidity: { value(message) { this[CUSTOM_VALIDITY] = String(message); } },
      checkValidity: { value() { if (!this.willValidate || this.validity.valid) return true; this.dispatchEvent(new Event("invalid", { cancelable: true })); return false; } },
      reportValidity: { value() { return this.checkValidity(); } },
    });
  }

  class HTMLLabelElement extends HTMLElement {
    // A click on the label that nothing inside it took is a click on its
    // control.
    _esdevActivation() {
      const label = this;
      return { activate() { label.control?.click?.(); } };
    }
    get control() {
      if (this.htmlFor) return Array.from(this.ownerDocument.getElementsByTagName("*")).find((element) => element.id === this.htmlFor && isLabelable(element)) ?? null;
      return collect(this, isLabelable)[0] ?? null;
    }
  }

  function isLabelable(element) {
    return ["button", "input", "select", "textarea"].includes(element.localName) || isFormAssociated(element);
  }

  function validDate(value) {
    const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
    if (!match) return false;
    const [year, month, day] = match.slice(1).map(Number);
    const date = new Date(Date.UTC(year, month - 1, day));
    return date.getUTCFullYear() === year && date.getUTCMonth() === month - 1 && date.getUTCDate() === day;
  }

  // A valid floating-point number, as HTML defines one: no leading or trailing
  // space, no hex, no `Infinity`.
  const FLOATING_POINT = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;

  function floatingPoint(value) {
    if (!FLOATING_POINT.test(value)) return null;
    const number = Number(value);
    return Number.isFinite(number) ? number : null;
  }

  // The value sanitization algorithm, which *filters* — it does not rewrite. A
  // `number` input holding `1.00` reads back `1.00`, not `1`: the string form is
  // the author's, and a control that canonicalized it would fight every
  // framework that compares what it wrote with what it reads.
  function sanitizeInputValue(type, value) {
    value = String(value);
    if (type === "number") return floatingPoint(value) === null ? "" : value;
    if (type === "date") return validDate(value) ? value : "";
    return value;
  }

  // `range` is the exception, and the specification says so: its value is
  // *clamped* to the range and snapped to the nearest step, and a value that is
  // no number at all becomes the range's default — the midpoint, which is why an
  // empty range input reads `50`.
  function sanitizeRangeValue(element, value) {
    const minimum = floatingPoint(element.getAttribute("min") ?? "") ?? 0;
    const maximum = Math.max(minimum, floatingPoint(element.getAttribute("max") ?? "") ?? 100);
    const number = floatingPoint(String(value));
    if (number === null) {
      const middle = minimum + (maximum - minimum) / 2;
      return String(snapToStep(element, middle, minimum));
    }
    return String(snapToStep(element, Math.min(maximum, Math.max(minimum, number)), minimum));
  }

  function snapToStep(element, number, base) {
    const attribute = element.getAttribute("step") ?? "";
    if (attribute.trim().toLowerCase() === "any") return number;
    const step = floatingPoint(attribute) ?? 1;
    if (!(step > 0)) return number;
    // Halfway rounds up, as a browser does: step 2 from 0 makes 5 into 6.
    const steps = Math.floor((number - base) / step + 0.5);
    const snapped = base + steps * step;
    // Float arithmetic leaves 0.30000000000000004 behind; the step's own decimal
    // places are how many the result can have.
    const places = (String(step).split(".")[1] ?? "").length;
    return places === 0 ? snapped : Number(snapped.toFixed(places));
  }

  function reflectString(attribute) {
    return {
      get() { return this.getAttribute(attribute) ?? ""; },
      set(value) { this.setAttribute(attribute, String(value)); },
    };
  }

  // A URL attribute reads back resolved against the element's base URL: ""
  // when it is absent, and as written when it does not parse.
  // `action` and `formAction` differ in one way: missing or empty, they read
  // as the document's URL.
  function reflectUrl(attribute, emptyIsDocumentUrl = false) {
    return {
      get() {
        const value = this.getAttribute(attribute);
        if (emptyIsDocumentUrl && (value === null || value === "")) return this.ownerDocument?.URL ?? "";
        if (value === null) return "";
        try {
          return new URL(value, this.baseURI).href;
        } catch {
          return value;
        }
      },
      set(value) { this.setAttribute(attribute, String(value)); },
    };
  }

  // HTMLHyperlinkElementUtils, for `<a>` and `<area>`: the parts of the
  // resolved `href`, each settable by rewriting the whole of it — and each the
  // empty string (or ":" for the protocol) when the href does not parse.
  function hyperlinkUrl(element) {
    const value = element.getAttribute("href");
    if (value === null) return null;
    try {
      return new URL(value, element.baseURI);
    } catch {
      return null;
    }
  }
  const HYPERLINK_PARTS = ["protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"];
  function hyperlinkUtils() {
    const properties = {
      href: reflectUrl("href"),
      origin: { get() { return hyperlinkUrl(this)?.origin ?? ""; } },
    };
    for (const part of HYPERLINK_PARTS) {
      properties[part] = {
        get() {
          const url = hyperlinkUrl(this);
          return url === null ? (part === "protocol" ? ":" : "") : url[part];
        },
        set(value) {
          const url = hyperlinkUrl(this);
          if (url === null) return;
          url[part] = String(value);
          this.setAttribute("href", url.href);
        },
      };
    }
    return properties;
  }
  const REFERRER_POLICIES = new Set(["no-referrer", "no-referrer-when-downgrade", "same-origin", "origin",
    "strict-origin", "origin-when-cross-origin", "strict-origin-when-cross-origin", "unsafe-url"]);
  // An enumerated attribute that reads back only a keyword it knows.
  function reflectReferrerPolicy() {
    return {
      get() {
        const value = (this.getAttribute("referrerpolicy") ?? "").toLowerCase();
        return REFERRER_POLICIES.has(value) ? value : "";
      },
      set(value) { this.setAttribute("referrerpolicy", String(value)); },
    };
  }

  function reflectBoolean(attribute) {
    return {
      get() { return this.hasAttribute(attribute); },
      set(value) { if (value) this.setAttribute(attribute, ""); else this.removeAttribute(attribute); },
    };
  }

  function reflectInteger(attribute, fallback, minimum = Number.NEGATIVE_INFINITY, refusesZero = false) {
    return {
      get() {
        const value = Number.parseInt(this.getAttribute(attribute) ?? "", 10);
        return Number.isFinite(value) && value >= minimum ? value : fallback;
      },
      set(value) {
        // Web IDL converts to `unsigned long` first, and a property "limited to
        // only positive numbers" then refuses zero rather than clamping it: a
        // framework's warning path is written against that error, so silently
        // accepting `size = 0` hides the mistake it exists to report.
        if (refusesZero) {
          const unsigned = Number(value);
          const wrapped = Number.isFinite(unsigned) ? Math.trunc(unsigned) >>> 0 : 0;
          if (wrapped === 0) throw domError("IndexSizeError", `${attribute} cannot be zero.`);
          this.setAttribute(attribute, String(wrapped));
          return;
        }
        value = Number(value);
        value = Number.isFinite(value) ? Math.max(minimum, Math.trunc(value)) : fallback;
        this.setAttribute(attribute, String(value));
      },
    };
  }

  function installReflectors(Class, strings = {}, booleans = {}, integers = {}) {
    const properties = {};
    for (const [property, attribute] of Object.entries(strings)) properties[property] = reflectString(attribute);
    for (const [property, attribute] of Object.entries(booleans)) properties[property] = reflectBoolean(attribute);
    for (const [property, [attribute, fallback, minimum, refusesZero]] of Object.entries(integers)) {
      properties[property] = reflectInteger(attribute, fallback, minimum, refusesZero);
    }
    defineIdl(Class.prototype, properties);
  }

  // ARIAMixin: every one of these reflects to its attribute, and reads back
  // `null` rather than `""` when the attribute is absent. `internals`' copies
  // are deliberately *not* these — those are defaults the element carries
  // without writing anything into the markup.
  const ARIA_PROPERTIES = [
    "role", "ariaAtomic", "ariaAutoComplete", "ariaBrailleLabel", "ariaBrailleRoleDescription", "ariaBusy",
    "ariaChecked", "ariaColCount", "ariaColIndex", "ariaColSpan", "ariaCurrent", "ariaDescription",
    "ariaDisabled", "ariaExpanded", "ariaHasPopup", "ariaHidden", "ariaInvalid", "ariaKeyShortcuts",
    "ariaLabel", "ariaLevel", "ariaLive", "ariaModal", "ariaMultiLine", "ariaMultiSelectable",
    "ariaOrientation", "ariaPlaceholder", "ariaPosInSet", "ariaPressed", "ariaReadOnly", "ariaRelevant",
    "ariaRequired", "ariaRoleDescription", "ariaRowCount", "ariaRowIndex", "ariaRowSpan", "ariaSelected",
    "ariaSetSize", "ariaSort", "ariaValueMax", "ariaValueMin", "ariaValueNow", "ariaValueText",
  ];

  for (const property of ARIA_PROPERTIES) {
    const attribute = property === "role" ? "role" : `aria-${property.slice(4).toLowerCase()}`;
    Object.defineProperty(Element.prototype, property, {
      get() { return this.getAttribute(attribute); },
      set(value) {
        if (value === null || value === undefined) this.removeAttribute(attribute);
        else this.setAttribute(attribute, String(value));
      },
      enumerable: true,
      configurable: true,
    });
  }

  installReflectors(HTMLElement,
    { id: "id", className: "class", title: "title", lang: "lang", dir: "dir", slot: "slot" },
    { hidden: "hidden", inert: "inert" });
  installReflectors(HTMLInputElement,
    { accept: "accept", alt: "alt", autocomplete: "autocomplete", formEnctype: "formenctype", formMethod: "formmethod", formTarget: "formtarget", name: "name", placeholder: "placeholder" },
    { disabled: "disabled", formNoValidate: "formnovalidate", multiple: "multiple", readOnly: "readonly", required: "required" },
    { maxLength: ["maxlength", -1, -1], minLength: ["minlength", -1, -1], size: ["size", 20, 1, true] });
  installReflectors(HTMLButtonElement,
    { formEnctype: "formenctype", formMethod: "formmethod", formTarget: "formtarget", name: "name", value: "value" },
    { disabled: "disabled", formNoValidate: "formnovalidate" });
  installReflectors(HTMLDialogElement, {}, { open: "open" });
  installReflectors(HTMLDetailsElement, { name: "name" }, { open: "open" });
  installReflectors(HTMLCanvasElement, {}, {}, { width: ["width", 300, 0], height: ["height", 150, 0] });
  defineIdl(HTMLAnchorElement.prototype, {
    ...hyperlinkUtils(),
    referrerPolicy: reflectReferrerPolicy(),
    // The text of the link, as `textContent` is.
    text: {
      get() { return this.textContent; },
      set(value) { this.textContent = value; },
    },
  });
  installReflectors(HTMLAnchorElement, { target: "target", download: "download", ping: "ping", rel: "rel", hreflang: "hreflang", type: "type" });
  installReflectors(HTMLTableElement, { border: "border" });
  installReflectors(HTMLFormElement, { name: "name", target: "target" }, { noValidate: "novalidate" });
  installReflectors(HTMLLabelElement, { htmlFor: "for" });
  installReflectors(HTMLSelectElement,
    { name: "name" },
    { disabled: "disabled", multiple: "multiple", required: "required" },
    { size: ["size", 0, 0] });
  installReflectors(HTMLTextAreaElement,
    { name: "name", placeholder: "placeholder" },
    { disabled: "disabled", readOnly: "readonly", required: "required" },
    { cols: ["cols", 20, 1], rows: ["rows", 2, 1], maxLength: ["maxlength", -1, -1], minLength: ["minlength", -1, -1] });
  installReflectors(HTMLFieldSetElement, { name: "name" }, { disabled: "disabled" });
  installReflectors(HTMLOptGroupElement, { label: "label" }, { disabled: "disabled" });
  installValidation(HTMLInputElement);
  installValidation(HTMLSelectElement);
  installValidation(HTMLTextAreaElement);
  defineIdl(HTMLElement.prototype, {
    contentEditable: {
      get() {
        const value = this.getAttribute("contenteditable");
        return value === null ? "inherit" : ["true", "false", "plaintext-only"].includes(value.toLowerCase()) ? value.toLowerCase() : "inherit";
      },
      set(value) {
        value = String(value).toLowerCase();
        if (!["true", "false", "plaintext-only", "inherit"].includes(value)) throw new SyntaxError("contentEditable must be 'true', 'false', 'plaintext-only', or 'inherit'.");
        if (value === "inherit") this.removeAttribute("contenteditable"); else this.setAttribute("contenteditable", value);
      },
    },
    isContentEditable: {
      get() {
        for (let element = this; element; element = element.parentElement) {
          const value = element.contentEditable;
          if (value === "true" || value === "plaintext-only") return true;
          if (value === "false") return false;
        }
        return false;
      },
    },
    translate: {
      get() { return this.getAttribute("translate")?.toLowerCase() !== "no"; },
      set(value) { this.setAttribute("translate", value ? "yes" : "no"); },
    },
    draggable: {
      get() {
        const value = this.getAttribute("draggable");
        if (value !== null) return value.toLowerCase() === "true";
        return (this.localName === "a" || this.localName === "area") && this.hasAttribute("href") || this.localName === "img";
      },
      set(value) { this.setAttribute("draggable", value ? "true" : "false"); },
    },
    spellcheck: {
      get() { return this.getAttribute("spellcheck")?.toLowerCase() !== "false"; },
      set(value) { this.setAttribute("spellcheck", value ? "true" : "false"); },
    },
    tabIndex: {
      get() {
        const value = Number.parseInt(this.getAttribute("tabindex") ?? "", 10);
        if (Number.isFinite(value)) return value;
        return ["button", "input", "select", "textarea", "iframe"].includes(this.localName) || ["a", "area"].includes(this.localName) && this.hasAttribute("href") ? 0 : -1;
      },
      set(value) {
        value = Number(value);
        this.setAttribute("tabindex", String(Number.isFinite(value) ? Math.trunc(value) : -1));
      },
    },
  });
  defineIdl(HTMLInputElement.prototype, {
    type: { get() { return this.getAttribute("type") ?? "text"; }, set(value) { this.setAttribute("type", String(value)); } },
    value: {
      get() {
        const value = this[INPUT_VALUE] ?? this.defaultValue;
        return this.type === "range" ? sanitizeRangeValue(this, value) : sanitizeInputValue(this.type, value);
      },
      set(value) {
        this[INPUT_VALUE] = this.type === "range"
          ? sanitizeRangeValue(this, value)
          : sanitizeInputValue(this.type, value);
        if (selectionCapable(this)) {
          const end = this[INPUT_VALUE].length;
          this[INPUT_SELECTION_START] = end; this[INPUT_SELECTION_END] = end; this[INPUT_SELECTION_DIRECTION] = "none";
        }
      },
    },
    defaultValue: {
      get() { return this.getAttribute("value") ?? (["checkbox", "radio"].includes(this.type) ? "on" : ""); },
      set(value) { this.setAttribute("value", String(value)); },
    },
    checked: {
      get() { return this[INPUT_CHECKED] ?? this.defaultChecked; },
      set(value) {
        this[INPUT_CHECKED] = Boolean(value);
        if (this[INPUT_CHECKED]) unsetOtherRadios(this);
      },
    },
    indeterminate: { get() { return this[INPUT_INDETERMINATE]; }, set(value) { this[INPUT_INDETERMINATE] = Boolean(value); } },
    defaultChecked: { get() { return this.hasAttribute("checked"); }, set(value) { if (value) this.setAttribute("checked", ""); else this.removeAttribute("checked"); } },
    min: { get() { return this.getAttribute("min") ?? ""; }, set(value) { this.setAttribute("min", String(value)); } },
    max: { get() { return this.getAttribute("max") ?? ""; }, set(value) { this.setAttribute("max", String(value)); } },
    pattern: { get() { return this.getAttribute("pattern") ?? ""; }, set(value) { this.setAttribute("pattern", String(value)); } },
    step: { get() { return this.getAttribute("step") ?? ""; }, set(value) { this.setAttribute("step", String(value)); } },
    valueAsNumber: {
      get() {
        if (this.type === "number") return this.value === "" ? NaN : Number(this.value);
        if (this.type === "date") return this.value === "" ? NaN : Date.parse(`${this.value}T00:00:00.000Z`);
        return NaN;
      },
      set(value) {
        if (!(["number", "date"].includes(this.type))) throw new DOMException("This input type has no numeric value.", "InvalidStateError");
        if (Number.isNaN(Number(value))) { this.value = ""; return; }
        if (this.type === "number") { this.value = Number(value); return; }
        this.valueAsDate = new Date(Number(value));
      },
    },
    valueAsDate: {
      get() { return this.type === "date" && this.value !== "" ? new Date(`${this.value}T00:00:00.000Z`) : null; },
      set(value) {
        if (this.type !== "date") throw new DOMException("This input type has no date value.", "InvalidStateError");
        if (value === null) { this.value = ""; return; }
        if (!(value instanceof Date) || Number.isNaN(value.getTime())) throw new TypeError("valueAsDate expects a valid Date");
        this.value = `${value.getUTCFullYear().toString().padStart(4, "0")}-${(value.getUTCMonth() + 1).toString().padStart(2, "0")}-${value.getUTCDate().toString().padStart(2, "0")}`;
      },
    },
  });

  // The text control selection APIs (HTML §4.10.20), for <input> and
  // <textarea> alike. Each member is the element's own prototype's, as a
  // browser's is: Testing Library's user-event wraps `select`,
  // `setSelectionRange`, `selectionStart`, `selectionEnd` and `setRangeText`
  // by reading them off `element.constructor.prototype`, and refuses an
  // element whose interface does not carry them.
  //
  // `selectionStart` and its kin, `setSelectionRange` and `setRangeText` apply
  // to a textarea and to the input types with a plain text value; `select()`
  // applies to more of them, and is a no-op on the ones with no text selection
  // to show (email, number, the dates).
  const SELECT_APPLIES = new Set(["text", "search", "tel", "url", "email", "password", "date", "month", "week", "time", "datetime-local", "number", "file"]);
  function selectionCapable(control) {
    return control instanceof HTMLTextAreaElement || ["text", "search", "tel", "url", "password"].includes(control.type);
  }
  function selectionRange(control) {
    const end = control.value.length;
    const start = control[INPUT_SELECTION_START] ?? end;
    return [Math.min(start, end), Math.min(control[INPUT_SELECTION_END] ?? end, end)];
  }
  function refuseSelection(control) {
    if (!selectionCapable(control)) throw domError("InvalidStateError", "This input type does not support selection.");
  }
  // "Set the selection range": clamped to the value, an end before the start
  // collapses onto the end, and a change fires `select` as a task.
  function setSelection(control, start, end, direction) {
    const length = control.value.length;
    start = Math.max(0, Math.min(length, Number(start) || 0));
    end = Math.max(0, Math.min(length, Number(end) || 0));
    if (end < start) start = end;
    direction = direction === "forward" || direction === "backward" ? direction : "none";
    const [oldStart, oldEnd] = selectionRange(control);
    const oldDirection = control[INPUT_SELECTION_DIRECTION];
    control[INPUT_SELECTION_START] = start; control[INPUT_SELECTION_END] = end; control[INPUT_SELECTION_DIRECTION] = direction;
    if (start !== oldStart || end !== oldEnd || direction !== oldDirection) {
      queueElementTask(() => control.dispatchEvent(new Event("select", { bubbles: true })));
    }
  }
  const textControlSelection = {
    selectionStart: {
      get() { return selectionCapable(this) ? selectionRange(this)[0] : null; },
      set(value) {
        refuseSelection(this);
        const end = selectionRange(this)[1];
        setSelection(this, value, Math.max(end, Number(value) || 0), this[INPUT_SELECTION_DIRECTION]);
      },
    },
    selectionEnd: {
      get() { return selectionCapable(this) ? selectionRange(this)[1] : null; },
      set(value) { refuseSelection(this); setSelection(this, selectionRange(this)[0], value, this[INPUT_SELECTION_DIRECTION]); },
    },
    selectionDirection: {
      get() { return selectionCapable(this) ? this[INPUT_SELECTION_DIRECTION] : null; },
      set(value) { refuseSelection(this); const [start, end] = selectionRange(this); setSelection(this, start, end, String(value)); },
    },
  };
  const textControlMethods = {
    select() {
      if (this instanceof HTMLInputElement && !SELECT_APPLIES.has(this.type)) return;
      if (!selectionCapable(this)) return;
      setSelection(this, 0, this.value.length, "none");
    },
    setSelectionRange(start, end, direction) {
      refuseSelection(this);
      setSelection(this, start, end, direction);
    },
    setRangeText(replacement, ...range) {
      refuseSelection(this);
      replacement = String(replacement);
      let [start, end] = selectionRange(this);
      let mode = "preserve";
      if (range.length > 0) {
        start = Number(range[0]) || 0;
        end = Number(range[1]) || 0;
        if (start > end) throw domError("IndexSizeError", "The start of the range is after its end.");
        if (range[2] !== undefined) mode = String(range[2]);
        if (!["select", "start", "end", "preserve"].includes(mode)) {
          throw new TypeError(`'${mode}' is not a valid SelectionMode.`);
        }
      }
      const value = this.value;
      start = Math.min(Math.max(0, start), value.length);
      end = Math.min(Math.max(0, end), value.length);
      let [selectionStart, selectionEnd] = selectionRange(this);
      const direction = this[INPUT_SELECTION_DIRECTION];
      const newEnd = start + replacement.length;
      const delta = replacement.length - (end - start);
      // Through the slot, not the `value` setter: that would move the
      // cursor to the end, and the selection mode is what decides it here.
      if (this instanceof HTMLTextAreaElement) this[TEXTAREA_VALUE] = value.slice(0, start) + replacement + value.slice(end);
      else this[INPUT_VALUE] = value.slice(0, start) + replacement + value.slice(end);
      if (mode === "select") { selectionStart = start; selectionEnd = newEnd; }
      else if (mode === "start") { selectionStart = start; selectionEnd = start; }
      else if (mode === "end") { selectionStart = newEnd; selectionEnd = newEnd; }
      else {
        if (selectionStart > end) selectionStart += delta;
        else if (selectionStart > start) selectionStart = start;
        if (selectionEnd > end) selectionEnd += delta;
        else if (selectionEnd > start) selectionEnd = newEnd;
      }
      setSelection(this, selectionStart, selectionEnd, direction);
    },
  };
  for (const Class of [HTMLInputElement, HTMLTextAreaElement]) {
    defineIdl(Class.prototype, textControlSelection);
    for (const [name, method] of Object.entries(textControlMethods)) {
      Object.defineProperty(Class.prototype, name, { value: method, writable: true, configurable: true, enumerable: true });
    }
  }
  defineIdl(HTMLButtonElement.prototype, {
    type: { get() { return this.getAttribute("type") ?? "submit"; }, set(value) { this.setAttribute("type", String(value)); } },
  });
  defineIdl(HTMLFormElement.prototype, {
    action: reflectUrl("action", true),
    method: { get() { return (this.getAttribute("method") ?? "get").toLowerCase(); }, set(value) { this.setAttribute("method", String(value).toLowerCase()); } },
    enctype: { get() { return this.getAttribute("enctype") ?? "application/x-www-form-urlencoded"; }, set(value) { this.setAttribute("enctype", String(value)); } },
  });
  defineIdl(HTMLButtonElement.prototype, { formAction: reflectUrl("formaction", true) });
  defineIdl(HTMLInputElement.prototype, { formAction: reflectUrl("formaction", true) });
  for (const Class of [HTMLInputElement, HTMLButtonElement, HTMLSelectElement, HTMLTextAreaElement]) {
    Object.defineProperty(Class.prototype, "form", { configurable: true, enumerable: true, get() { return formOwner(this); } });
    Object.defineProperty(Class.prototype, "labels", { configurable: true, enumerable: true,
      get() {
        return new HTMLCollection(this.ownerDocument, (root) => collect(root, (element) => element instanceof HTMLLabelElement && element.control === this));
      },
    });
  }

  // Geometry, as zeros. There is no box model, so every number here is 0 and
  // every scroll is a no-op — but the members exist, because feature-probing
  // code reads them before it does anything interesting and should not explode.
  // `docs/ESDEV-DOM.md` records this as the layout non-goal.
  class DOMRectReadOnly {
    constructor(x = 0, y = 0, width = 0, height = 0) {
      defineIdl(this, {
        x: { value: Number(x), enumerable: true },
        y: { value: Number(y), enumerable: true },
        width: { value: Number(width), enumerable: true },
        height: { value: Number(height), enumerable: true },
      });
    }
    get top() { return Math.min(this.y, this.y + this.height); }
    get bottom() { return Math.max(this.y, this.y + this.height); }
    get left() { return Math.min(this.x, this.x + this.width); }
    get right() { return Math.max(this.x, this.x + this.width); }
    toJSON() {
      const { x, y, width, height, top, right, bottom, left } = this;
      return { x, y, width, height, top, right, bottom, left };
    }
  }

  class DOMRect extends DOMRectReadOnly {
    static fromRect(other = {}) { return new DOMRect(other.x, other.y, other.width, other.height); }
  }

  const ZERO_METRICS = ["offsetWidth", "offsetHeight", "offsetTop", "offsetLeft", "clientWidth", "clientHeight", "clientTop", "clientLeft", "scrollWidth", "scrollHeight"];

  for (const name of ZERO_METRICS) {
    Object.defineProperty(Element.prototype, name, { get() { return 0; }, configurable: true });
  }
  defineIdl(Element.prototype, {
    // Assignable and still zero, which is what a browser answers for an element
    // that cannot scroll — and without layout, none of them can.
    scrollTop: { get() { return 0; }, set(_value) {}, configurable: true },
    scrollLeft: { get() { return 0; }, set(_value) {}, configurable: true },
    getBoundingClientRect: { value() { return new DOMRect(); }, writable: true, configurable: true },
    getClientRects: { value() { return Object.freeze([]); }, writable: true, configurable: true },
    scrollIntoView: { value() {}, writable: true, configurable: true },
    scroll: { value() {}, writable: true, configurable: true },
    scrollTo: { value() {}, writable: true, configurable: true },
    scrollBy: { value() {}, writable: true, configurable: true },
  });

  // The popover API, as state and events. There is no top layer to put anything
  // in, so what is observable is what is implemented: which popover is open,
  // `:popover-open`, and the `beforetoggle`/`toggle` events either side of the
  // change.
  const POPOVER_VALUES = new Set(["auto", "manual", "hint"]);

  function popoverKind(element) {
    return popoverKindOf(element.getAttribute("popover"));
  }

  function popoverKindOf(written) {
    if (written === null) return null;
    const value = written.toLowerCase();
    if (value === "") return "auto";
    return POPOVER_VALUES.has(value) ? value : "manual";
  }

  // The popovers a document is showing, in the order they were shown. `auto`
  // and `hint` are the two stacks the specification keeps: each popover in one
  // was opened from the one before it. A manual popover is in neither.
  const SHOWN_POPOVERS = new WeakMap();
  function popoversOf(document) {
    let shown = SHOWN_POPOVERS.get(document);
    if (!shown) SHOWN_POPOVERS.set(document, shown = { all: new Set(), auto: [], hint: [], hintParent: null, showing: false, hiding: 0 });
    return shown;
  }

  function flatParent(node) {
    const parent = node.parentNode;
    return parent instanceof ShadowRoot ? parent.host : assignedSlotFor(node) ?? parent;
  }

  // Whether a popover that should now be `open` or not is, and so can change:
  // throws for an element that is no popover, or cannot be shown where it is.
  function popoverReady(element, open, document = element.ownerDocument) {
    if (popoverKind(element) === null) throw domError("NotSupportedError", "This element is not a popover.");
    if ((element[POPOVER_OPEN] === true) !== open) return false;
    if (!open && !element.isConnected) throw domError("InvalidStateError", "A popover must be in the document to be shown.");
    if (element.ownerDocument !== document) throw domError("InvalidStateError", "The popover moved to another document.");
    return true;
  }

  // The popover `element` is opened from: the last one shown that it, or the
  // button that opens it, is inside.
  function popoverAncestor(shown, element, source) {
    const stack = [...shown.auto, ...shown.hint];
    let found = -1;
    for (const start of [element, source]) {
      for (let node = start && flatParent(start); node; node = flatParent(node)) {
        found = Math.max(found, stack.indexOf(node));
      }
    }
    return stack[found] ?? null;
  }

  // Hides what was opened after `endpoint` in one stack, the last first; all of
  // it when `endpoint` is not in that stack.
  function hidePopoversAfter(shown, stack, endpoint, fireEvents) {
    const keep = shown[stack].slice(0, shown[stack].indexOf(endpoint) + 1);
    for (const popover of shown[stack].slice(keep.length).reverse()) hidePopover(popover, fireEvents);
    // One shown by a handler of the events above goes too, without its own.
    for (const popover of shown[stack].slice().reverse()) {
      if (!keep.includes(popover)) hidePopover(popover, false);
    }
  }

  function showPopover(element, source) {
    const document = element.ownerDocument;
    const shown = popoversOf(document);
    if (shown.showing || shown.hiding > 0) {
      throw domError("InvalidStateError", "A popover cannot be shown while another is being shown or hidden.");
    }
    if (!popoverReady(element, false)) return;
    shown.showing = true;
    try {
      const event = new ToggleEvent("beforetoggle", { oldState: "closed", newState: "open", cancelable: true, source });
      if (!element.dispatchEvent(event) || !popoverReady(element, false, document)) return;
      const kind = popoverKind(element);
      if (kind !== "manual") {
        const ancestor = popoverAncestor(shown, element, source);
        // Nothing opened from a hint outlives it, whatever it asks to be.
        const stack = kind === "hint" || shown.hint.includes(ancestor) ? "hint" : "auto";
        hidePopoversAfter(shown, "hint", ancestor, true);
        if (stack === "auto") hidePopoversAfter(shown, "auto", ancestor, true);
        if (popoverKind(element) !== kind) throw domError("InvalidStateError", "The popover changed kind while it was being shown.");
        if (!popoverReady(element, false, document)) return;
        if (stack === "hint" && shown.auto.includes(ancestor)) shown.hintParent = ancestor;
        shown[stack].push(element);
      }
      shown.all.add(element);
      element[POPOVER_OPEN] = true;
      queueToggle(element, "closed", "open", source);
    } finally {
      shown.showing = false;
    }
  }

  // Popovers this one is in the middle of hiding: hiding one again from its own
  // `beforetoggle` finishes the job without a second round of events.
  const HIDING_POPOVERS = new WeakSet();
  function hidePopover(element, fireEvents) {
    if (!element[POPOVER_OPEN]) return;
    const shown = popoversOf(element.ownerDocument);
    const nested = HIDING_POPOVERS.has(element);
    HIDING_POPOVERS.add(element);
    shown.hiding += 1;
    try {
      if (nested) fireEvents = false;
      if (shown.hint.includes(element)) hidePopoversAfter(shown, "hint", element, fireEvents);
      if (shown.hintParent === element) hidePopoversAfter(shown, "hint", null, fireEvents);
      if (shown.auto.includes(element)) hidePopoversAfter(shown, "auto", element, fireEvents);
      if (!element[POPOVER_OPEN]) return;
      if (fireEvents) {
        fireBeforeToggle(element, "open", "closed");
        if (!element[POPOVER_OPEN]) return;
      }
      element[POPOVER_OPEN] = false;
      shown.all.delete(element);
      shown.auto = shown.auto.filter((popover) => popover !== element);
      shown.hint = shown.hint.filter((popover) => popover !== element);
      if (shown.hintParent === element || shown.hint.length === 0) shown.hintParent = null;
      if (fireEvents) queueToggle(element, "open", "closed");
    } finally {
      if (!nested) HIDING_POPOVERS.delete(element);
      shown.hiding -= 1;
    }
  }

  // A popover taken out of the document stops being shown, and says nothing.
  function hideRemovedPopovers(document, removed) {
    const shown = SHOWN_POPOVERS.get(document);
    if (!shown || shown.all.size === 0) return;
    for (const popover of [...shown.all]) {
      if (isHostIncludingInclusiveAncestor(removed, popover)) hidePopover(popover, false);
    }
  }

  defineIdl(HTMLElement.prototype, {
    popover: {
      get() {
        const value = popoverKind(this);
        return value === null ? null : value;
      },
      set(value) {
        if (value === null || value === undefined) this.removeAttribute("popover");
        else this.setAttribute("popover", String(value));
      },
      enumerable: true,
      configurable: true,
    },
    showPopover: { value(options) {
      showPopover(this, options?.source ?? null);
    }, writable: true, configurable: true },
    hidePopover: { value() {
      if (popoverReady(this, true)) hidePopover(this, true);
    }, writable: true, configurable: true },
    togglePopover: { value(options) {
      const force = typeof options === "object" ? options?.force : options;
      const open = this[POPOVER_OPEN] === true;
      if (open && !force) hidePopover(this, true);
      else if (force === undefined || force) showPopover(this, options?.source ?? null);
      else popoverReady(this, open);
      return this[POPOVER_OPEN] === true;
    }, writable: true, configurable: true },
    _esdevPopoverOpen: { value() { return this[POPOVER_OPEN] === true; } },
  });

  Object.defineProperty(HTMLElement.prototype, "attachInternals", { configurable: true, enumerable: true,
    value() {
      // Only a custom element has internals, and only one set of them: a
      // built-in has nothing to attach, and a second call would hand a second
      // party the same element's private surface.
      const state = slots(this);
      const custom = state.customDefined === true || state.customPrecustomized === true;
      if (!custom || !isValidCustomElementName(this.localName)) {
        throw domError("NotSupportedError", "Only a defined custom element has internals.");
      }
      if (this[INTERNALS]) throw domError("NotSupportedError", "This element already has internals attached.");
      const internals = new ElementInternals(this, VALIDITY_BRAND);
      Object.defineProperty(this, INTERNALS, { value: internals });
      return internals;
    },
    writable: true,
    configurable: true,
  });

  class DocumentFragment extends Node {
    constructor(ownerDocument = currentDocument) { super(Node.DOCUMENT_FRAGMENT_NODE, "#document-fragment", ownerDocument); }
    get children() {
      const state = slots(this);
      return state.children ??= new HTMLCollection(this, (root) => Array.from(root._esdevChildren()).filter((node) => node instanceof Element));
    }
    get firstElementChild() { return this.children.item(0); }
    get lastElementChild() { return this.children.item(this.children.length - 1); }
    get childElementCount() { return this.children.length; }
    // NonElementParentNode: a fragment and a shadow root answer this as a
    // document does, and it is the idiomatic call inside a shadow root.
    getElementById(id) {
      id = String(id);
      return collect(this, (element) => element.id === id)[0] ?? null;
    }
  }

  class ShadowRoot extends DocumentFragment {
    constructor(host, options) {
      super(host.ownerDocument);
      Object.defineProperty(this, SHADOW_OPTIONS, {
        value: {
          host,
          mode: options.mode,
          delegatesFocus: Boolean(options.delegatesFocus),
          clonable: Boolean(options.clonable),
          serializable: Boolean(options.serializable),
          slotAssignment: options.slotAssignment === "manual" ? "manual" : "named",
        },
      });
    }
    get host() { return this[SHADOW_OPTIONS].host; }
    get mode() { return this[SHADOW_OPTIONS].mode; }
    get delegatesFocus() { return this[SHADOW_OPTIONS].delegatesFocus; }
    get clonable() { return this[SHADOW_OPTIONS].clonable; }
    get serializable() { return this[SHADOW_OPTIONS].serializable; }
    get slotAssignment() { return this[SHADOW_OPTIONS].slotAssignment; }
    _eventParent(event) { return event.composed ? this.host : null; }
  }

  // The slot a node is assigned to, from the node's side. It is the same
  // question `slot.assignedNodes()` answers, asked the other way round, and a
  // component reads it to know whether it was projected at all.
  // `formDisabledCallback` is about the *computed* disabled state, so a
  // fieldset turning itself off has to tell the form-associated custom elements
  // inside it — and only the ones whose answer actually changed.
  function notifyDisabled(root) {
    const candidates = [root, ...collect(root, (element) => isFormAssociated(element))];
    for (const control of candidates) {
      if (!isFormAssociated(control)) continue;
      const state = isDisabled(control);
      if (control[FORM_DISABLED] === state) continue;
      control[FORM_DISABLED] = state;
      control.formDisabledCallback?.(state);
    }
  }

  function assignedSlotFor(node) {
    const host = node.parentElement;
    const root = host?.[SHADOW_ROOT];
    if (!root) return null;
    for (const slot of collect(root, (element) => element instanceof HTMLSlotElement)) {
      if (slot._assignedNodes().includes(node)) return slot;
    }
    return null;
  }

  class HTMLSlotElement extends HTMLElement {
    get name() { return this.getAttribute("name") ?? ""; }
    set name(value) { this.setAttribute("name", String(value)); }
    // In a manual-assignment root the `slot` attribute means nothing: a slot
    // holds what `assign()` gave it, and only those of its host's children.
    assign(...nodes) {
      this[MANUAL_ASSIGNED] = nodes.filter((node) => node instanceof Node);
    }
    _assignedNodes() {
      const root = this.getRootNode();
      if (!(root instanceof ShadowRoot)) return [];
      if (root.slotAssignment === "manual") {
        return (this[MANUAL_ASSIGNED] ?? []).filter((node) => node.parentNode === root.host);
      }
      const name = this.name;
      return Array.from(root.host._esdevChildren()).filter((node) => {
        const slot = node instanceof Element ? node.getAttribute("slot") ?? "" : "";
        return slot === name;
      });
    }
    assignedNodes(options = {}) {
      const assigned = this._assignedNodes();
      if (!options.flatten) return assigned;
      // "Find flattened slottables": the assigned nodes, or this slot's own
      // children when nothing is assigned — and then every one of *those* that is
      // itself a slot in a shadow tree dissolves into what it would show. A slot
      // forwarded into another component's slot is the ordinary case, and
      // returning it verbatim is what made `queryAssignedElements` answer with a
      // `<slot>` instead of the nodes behind it.
      const slottables = assigned.length > 0 ? assigned : Array.from(this._esdevChildren());
      const flattened = [];
      for (const node of slottables) {
        if (node instanceof HTMLSlotElement && node.getRootNode() instanceof ShadowRoot) {
          flattened.push(...node.assignedNodes({ flatten: true }));
        } else {
          flattened.push(node);
        }
      }
      return flattened;
    }
    assignedElements(options = {}) {
      return this.assignedNodes(options).filter((node) => node instanceof Element);
    }
    // Queued rather than fired: `slotchange` is delivered at the microtask
    // checkpoint, once, however many children moved.
    _signalChange() {
      if (this[SLOT_PENDING]) return;
      this[SLOT_PENDING] = true;
      queueMicrotask(() => {
        this[SLOT_PENDING] = false;
        this.dispatchEvent(new Event("slotchange", { bubbles: true }));
      });
    }
  }

  // A node whose `slot` changed, or a slot whose `name` did: the slot that lost
  // it hears first, then the one that took it.
  function signalReassignment(element, before) {
    if (element instanceof HTMLSlotElement) {
      signalSlotChange(element.parentElement);
      return;
    }
    const after = assignedSlotFor(element);
    if (before === after) return;
    before?._signalChange();
    after?._signalChange();
  }

  // Every slot whose assignment a change to `host`'s children could alter.
  function signalSlotChange(host) {
    const root = host?.[SHADOW_ROOT];
    if (!root) return;
    for (const slot of collect(root, (element) => element instanceof HTMLSlotElement)) slot._signalChange();
  }

  // The "template contents owner": a second, inert document that owns a
  // document's templates' contents. `template.content.ownerDocument` is *not*
  // the template's own document, and code reads that — a fragment moved out of a
  // template is adopted, while the fragment itself stays where it is. The owner
  // is its own owner, so a template inside template content does not start a
  // chain of documents.
  const TEMPLATE_OWNER = Symbol("esdev DOM template contents owner");

  function templateContentsOwner(document) {
    if (document === null || document === undefined) return document;
    let owner = document[TEMPLATE_OWNER];
    if (owner === undefined) {
      // Of the same kind as the template's document: an HTML document's
      // templates parse and create as HTML.
      owner = isHTMLDocument(document) ? new HTMLDocument() : new Document();
      Object.defineProperty(owner, TEMPLATE_OWNER, { value: owner });
      Object.defineProperty(document, TEMPLATE_OWNER, { value: owner });
    }
    return owner;
  }

  class HTMLTemplateElement extends HTMLElement {
    constructor(name, ownerDocument) {
      super(name, ownerDocument);
      this[TEMPLATE_CONTENT] = new DocumentFragment(templateContentsOwner(ownerDocument));
      // Inert: a template's content belongs to no browsing context, so a custom
      // element written inside one is not upgraded and is not `:defined` until
      // the content is cloned into a tree that is.
      this[TEMPLATE_CONTENT][INERT] = true;
    }

    // `[SameObject] readonly attribute DocumentFragment content`: an own data
    // property would be writable, enumerable and invisible to anything that
    // looks the interface up on the prototype.
    get content() { return this[TEMPLATE_CONTENT]; }
  }

  // The four insertion positions, resolved once: `insertAdjacentHTML` in
  // parse.js needs exactly the same validation and reference child, and the
  // errors are observable — an unknown position is a SyntaxError, and a
  // sibling insertion with no element parent is NoModificationAllowedError.
  Object.defineProperty(Node.prototype, "assignedSlot", {
    get() { return assignedSlotFor(this); },
    configurable: true,
  });

  defineIdl(Element.prototype, {
    _adjacentPosition: { value(where) {
      switch (String(where).toLowerCase()) {
        case "beforebegin":
        case "afterend": {
          const parent = this.parentNode;
          if (!parent || parent instanceof Document) {
            throw domError("NoModificationAllowedError", "There is no parent to insert a sibling into.");
          }
          return { parent, reference: where.toLowerCase() === "beforebegin" ? this : this.nextSibling, context: parent };
        }
        case "afterbegin":
          return { parent: this, reference: this.firstChild, context: this };
        case "beforeend":
          return { parent: this, reference: null, context: this };
        default:
          throw domError("SyntaxError", `'${where}' is not a valid insertion position.`);
      }
    } },
    insertAdjacentElement: { value(where, element) {
      if (!(element instanceof Element)) throw new TypeError("insertAdjacentElement expects an Element");
      const { parent, reference } = this._adjacentPosition(where);
      parent._preInsert(element, reference);
      return element;
    } },
    insertAdjacentText: { value(where, data) {
      const { parent, reference } = this._adjacentPosition(where);
      parent._preInsert((this.ownerDocument ?? this).createTextNode(String(data)), reference);
    } },
  });

  defineIdl(Element.prototype, {
    attachShadow: { value(options = {}) {
      // The specification's list, plus any valid custom element name. An
      // `<input>` cannot host a root, and a component that tries deserves to
      // hear so rather than to end up with a root nothing renders.
      if (!SHADOW_HOSTS.has(this.localName) && !(this.namespaceURI === HTML_NAMESPACE && isValidCustomElementName(this.localName))) {
        throw domError("NotSupportedError", `<${this.localName}> cannot host a shadow root.`);
      }
      if (this[SHADOW_ROOT]) throw domError("NotSupportedError", "This element already hosts a shadow root.");
      const mode = options.mode;
      if (mode !== "open" && mode !== "closed") throw new TypeError("attachShadow requires mode 'open' or 'closed'.");
      const root = new ShadowRoot(this, options);
      this[SHADOW_ROOT] = root;
      return root;
    } },
    shadowRoot: { get() { const root = this[SHADOW_ROOT]; return root?.mode === "open" ? root : null; } },
    // The cascade needs a closed root too — `:host` styles it either way — and
    // a method rather than a property keeps it off the ordinary surface.
    _esdevShadowRoot: { value() { return this[SHADOW_ROOT] ?? null; } },
  });

  class Document extends Node {
    constructor() {
      super(Node.DOCUMENT_NODE, "#document", null);
      slots(this).ownerDocument = this;
      slots(this).version = 0;
      // `new Document()` is an XML document, as it is in a browser; the
      // HTML-document subclass and `createDocument` say otherwise.
      slots(this).html = false;
      slots(this).contentType = "application/xml";
      slots(this).url = "about:blank";
      // The first document made is the one bare constructors belong to, unless
      // a window said otherwise. A later one — from `DOMParser` or
      // `createHTMLDocument` — does not steal them.
      currentDocument ??= this;
    }
    get documentElement() { return Array.from(this._esdevChildren()).find((node) => node instanceof Element) ?? null; }
    // What a document says about itself. There is no quirks mode here — the
    // parser does not implement one — and every document is UTF-8.
    get contentType() { return slots(this).contentType; }
    get URL() { return slots(this).url; }
    get documentURI() { return slots(this).url; }
    get compatMode() { return "CSS1Compat"; }
    get characterSet() { return "UTF-8"; }
    get charset() { return "UTF-8"; }
    get inputEncoding() { return "UTF-8"; }
    // Only a document with a browsing context has a location; the window's own
    // document answers with the window's.
    get location() { return null; }
    // The ParentNode members, which a Document has as much as an element does:
    // `document.firstElementChild` is the document element.
    get children() {
      const state = slots(this);
      return state.children ??= new HTMLCollection(this, (root) => Array.from(root._esdevChildren()).filter((node) => node instanceof Element));
    }
    get firstElementChild() { return this.children.item(0); }
    get lastElementChild() { return this.children.item(this.children.length - 1); }
    get childElementCount() { return this.children.length; }
    createElement(name, options = undefined) {
      name = String(name);
      if (!isValidElementLocalName(name)) throw domError("InvalidCharacterError", `"${name}" is not a valid element name.`);
      // ASCII-lowercased in an HTML document: `createElement("DIV")` makes a
      // `div`, and so does the parser. An XML document keeps the case, and makes
      // an HTML element only if it is XHTML.
      if (isHTMLDocument(this)) name = asciiLowercase(name);
      else if (this.contentType !== "application/xhtml+xml") return new Element(name, this, null);
      return withIsValue(new (elementClass(name))(name, this), options);
    }
    createElementNS(namespaceURI, qualifiedName, options = undefined) {
      const { namespace, prefix, localName } = validateAndExtract(namespaceURI, qualifiedName, "element");
      let element;
      if (namespace === HTML_NAMESPACE) element = withIsValue(new (elementClass(localName))(localName, this), options);
      // By exact local name: SVG is case-sensitive, so `CIRCLE` is an unknown
      // element with the base interface, exactly as in a browser.
      else if (namespace === SVG_NAMESPACE) element = new (SVG_ELEMENT_CLASSES[localName] ?? SVGElement)(localName, this, namespace);
      else if (namespace === MATHML_NAMESPACE) element = new MathMLElement(localName, this, namespace);
      else element = new Element(localName, this, namespace);
      element.prefix = prefix;
      return element;
    }
    createTextNode(data) { return new Text(data, this); }
    createComment(data) { return new Comment(data, this); }
    createCDATASection(data) {
      if (isHTMLDocument(this)) throw domError("NotSupportedError", "An HTML document cannot contain a CDATA section.");
      data = String(data);
      if (data.includes("]]>")) throw domError("InvalidCharacterError", "A CDATA section cannot contain ']]>'.");
      return new CDATASection(data, this);
    }
    createProcessingInstruction(target, data) {
      target = String(target);
      if (!/^[A-Za-z_][\w.-]*$/.test(target)) throw domError("InvalidCharacterError", "A processing instruction target must be a valid XML name.");
      if (String(data).includes("?>")) throw domError("InvalidCharacterError", "A processing instruction cannot contain '?>'.");
      return new ProcessingInstruction(target, data, this);
    }
    get doctype() { return Array.from(this._esdevChildren()).find((node) => node instanceof DocumentType) ?? null; }
    // A document has a window only when one installed itself over this getter.
    get defaultView() { return null; }
    // The first `title` element in tree order, created in the head on demand,
    // because head management libraries write it before reading it back.
    get title() {
      const element = collect(this, (node) => node.localName === "title" && node.namespaceURI === HTML_NAMESPACE)[0];
      return (element?.textContent ?? "").replace(/[\t\n\f\r ]+/g, " ").trim();
    }
    set title(value) {
      let element = collect(this, (node) => node.localName === "title" && node.namespaceURI === HTML_NAMESPACE)[0];
      if (!element) {
        const head = this.head ?? this.documentElement;
        if (!head) return;
        element = this.createElement("title");
        head._insert(element, null);
      }
      element.textContent = String(value);
    }
    get implementation() {
      this[IMPLEMENTATION] ??= new DOMImplementation(this, IMPLEMENTATION_BRAND);
      return this[IMPLEMENTATION];
    }
    createDocumentFragment() { return new DocumentFragment(this); }
    createTreeWalker(root, whatToShow = NodeFilter.SHOW_ALL, filter = null) {
      return new TreeWalker(root, whatToShow, filter, TRAVERSAL);
    }
    // Legacy, and still normative: a library that builds events this way is
    // asking for an interface by name. The modern names are answered; the
    // HTML4 aliases are refused with the constructor to use.
    createEvent(interfaceName) {
      if (typeof events.createLegacy !== "function") {
        throw domError("NotSupportedError", "This DOM has no event interfaces to create.");
      }
      return events.createLegacy(interfaceName);
    }
    createNodeIterator(root, whatToShow = NodeFilter.SHOW_ALL, filter = null) {
      return new NodeIterator(root, whatToShow, filter, TRAVERSAL);
    }
    createAttribute(name) {
      name = String(name);
      if (!isValidAttributeLocalName(name)) throw domError("InvalidCharacterError", `"${name}" is not a valid attribute name.`);
      return new Attr(isHTMLDocument(this) ? asciiLowercase(name) : name, "", this);
    }
    createAttributeNS(namespaceURI, qualifiedName) {
      const { namespace, prefix, localName } = validateAndExtract(namespaceURI, qualifiedName, "attribute");
      return new Attr(localName, "", this, namespace, prefix);
    }
    getElementsByTagName(name) { return elementsByQualifiedName(this, String(name)); }
    getElementsByTagNameNS(namespace, localName) { return elementsByNamespace(this, namespace, localName); }
    getElementsByClassName(names) {
      const expected = String(names).split(/[\t\n\f\r ]+/).filter(Boolean);
      return new HTMLCollection(this, (root) => collect(root, (element) => {
        const classes = new Set((element.getAttribute("class") ?? "").split(/[\t\n\f\r ]+/).filter(Boolean));
        return expected.every((name) => classes.has(name));
      }));
    }
    getElementById(id) {
      id = String(id);
      return collect(this, (element) => element.id === id)[0] ?? null;
    }
    adoptNode(node) {
      if (!(node instanceof Node) || node instanceof Document) throw domError("NotSupportedError", "A document cannot be adopted.");
      // A shadow root is a fragment with a host, and its host is what owns it: it
      // cannot be adopted away on its own.
      if (node instanceof ShadowRoot) throw domError("HierarchyRequestError", "A shadow root cannot be adopted.");
      if (node.parentNode) node.parentNode._remove(node);
      adoptInto(this, node);
      return node;
    }
    importNode(node, deep = false) {
      if (!(node instanceof Node) || node instanceof Document) throw domError("NotSupportedError", "A document cannot be imported.");
      const copy = node.cloneNode(deep);
      descendants(copy, (item) => { slots(item).ownerDocument = this; });
      return copy;
    }
  }

  // `[SameObject] readonly attribute DOMImplementation implementation`, and like
  // ValidityState it has no constructor of its own in Web IDL.
  const IMPLEMENTATION_BRAND = Symbol("esdev DOM implementation brand");


  // An HTML document is its own interface: a browser's `document`, a
  // `DOMParser` text/html parse and `createHTMLDocument()` are all
  // `HTMLDocument`, and code reads that through `Object.prototype.toString`
  // and `instanceof`. `new Document()` and an XML `createDocument()` stay
  // plain, as they do in a browser.
  class HTMLDocument extends Document {
    constructor() {
      super();
      slots(this).html = true;
      slots(this).contentType = "text/html";
    }
  }
  // What `createDocument` makes: an XML document, whose content type follows
  // the namespace of its root.
  class XMLDocument extends Document {}

  class DOMImplementation {
    constructor(document, brand) {
      if (brand !== IMPLEMENTATION_BRAND) throw new TypeError("Illegal constructor");
      Object.defineProperty(this, IMPLEMENTATION, { value: document });
    }
    // Long obsolete, and specified to answer true to everything.
    hasFeature() { return true; }
    createDocumentType(name, publicId, systemId) {
      if (arguments.length < 3) throw new TypeError("createDocumentType takes a name, a public ID and a system ID.");
      name = String(name);
      if (!isValidDoctypeName(name)) throw domError("InvalidCharacterError", `"${name}" is not a valid doctype name.`);
      return new DocumentType(name, publicId, systemId, this[IMPLEMENTATION]);
    }
    // An XML document with an optional root element: no XML *parsing* is
    // involved, and this is what a sanitiser building a namespaced document for
    // comparison needs.
    createDocument(namespaceURI, qualifiedName, doctype = null) {
      if (arguments.length < 2) throw new TypeError("createDocument takes a namespace and a qualified name.");
      const document = new XMLDocument();
      const name = qualifiedName === null ? "" : String(qualifiedName);
      const element = name === "" ? null : document.createElementNS(namespaceURI, name);
      if (doctype !== null && doctype !== undefined) {
        if (!(doctype instanceof DocumentType)) throw new TypeError("createDocument doctype must be a DocumentType");
        document._preInsert(doctype, null);
      }
      if (element) document._preInsert(element, null);
      const namespace = namespaceURI == null || namespaceURI === "" ? null : String(namespaceURI);
      slots(document).contentType = namespace === HTML_NAMESPACE ? "application/xhtml+xml"
        : namespace === SVG_NAMESPACE ? "image/svg+xml" : "application/xml";
      return document;
    }
    createHTMLDocument(title = undefined) {
      const document = new HTMLDocument();
      document._preInsert(new DocumentType("html", "", "", document), null);
      const html = document.createElement("html");
      const head = document.createElement("head");
      const body = document.createElement("body");
      html._insertMany([head, body], null);
      document._preInsert(html, null);
      if (title !== undefined) {
        const element = document.createElement("title");
        element._insert(document.createTextNode(String(title)), null);
        head._insert(element, null);
      }
      // `head` and `body` are per-document accessors on the instance, the same
      // shape the test realm's own document gets.
      defineIdl(document, { head: { get: () => head }, body: { get: () => body } });
      return document;
    }
  }

  // Pre-order, with the reference node and `pointerBeforeReferenceNode` the
  // specification names. It is not a TreeWalker with a different surface: a
  // NodeIterator's position is *between* nodes, which is what makes going
  // forward and then back land on the same node rather than skipping one.
  // Traversal, from the DOM specification's algorithms. Both kinds share
  // "filter": the node type against `whatToShow`, then the filter — a function
  // called as itself, or an object whose `acceptNode` is called on it — with a
  // flag that makes a filter walking its own traverser an InvalidStateError.
  const TRAVERSAL = Symbol("esdev DOM traversal");
  function traversalFilter(traverser, node) {
    const state = traverser[TRAVERSAL];
    if (state.active) throw domError("InvalidStateError", "A traversal filter cannot use the traverser it filters for.");
    if (!(state.whatToShow & (1 << (node.nodeType - 1)))) return NodeFilter.FILTER_SKIP;
    const filter = state.filter;
    if (filter === null) return NodeFilter.FILTER_ACCEPT;
    state.active = true;
    try {
      let result;
      if (typeof filter === "function") result = filter.call(undefined, node);
      else {
        const accept = filter.acceptNode;
        if (typeof accept !== "function") throw new TypeError("A NodeFilter needs an acceptNode method.");
        result = accept.call(filter, node);
      }
      // `unsigned short`, as Web IDL converts it.
      const number = Number(result);
      return Number.isFinite(number) ? Math.trunc(number) & 0xFFFF : 0;
    } finally {
      state.active = false;
    }
  }
  function traversalState(root, whatToShow, filter) {
    if (!(root instanceof Node)) throw new TypeError("A traversal root must be a Node");
    const number = Number(whatToShow);
    return {
      root,
      whatToShow: Number.isFinite(number) ? Math.trunc(number) >>> 0 : 0,
      filter: filter ?? null,
      active: false,
    };
  }

  // Every NodeIterator that may need its reference moved when a node leaves
  // the tree, held weakly so an abandoned iterator costs nothing.
  const liveIterators = new Set();

  class NodeIterator {
    constructor(root, whatToShow, filter, brand) {
      if (brand !== TRAVERSAL) throw new TypeError("Illegal constructor");
      this[TRAVERSAL] = { ...traversalState(root, whatToShow, filter), reference: root, before: true };
      liveIterators.add(new WeakRef(this));
    }
    get root() { return this[TRAVERSAL].root; }
    get whatToShow() { return this[TRAVERSAL].whatToShow; }
    get filter() { return this[TRAVERSAL].filter; }
    get referenceNode() { return this[TRAVERSAL].reference; }
    get pointerBeforeReferenceNode() { return this[TRAVERSAL].before; }
    _traverse(next) {
      const state = this[TRAVERSAL];
      let node = state.reference;
      let before = state.before;
      for (;;) {
        if (next) {
          if (!before) {
            node = following(node, state.root);
            if (!node) return null;
          } else before = false;
        } else if (before) {
          node = preceding(node, state.root);
          if (!node) return null;
        } else before = true;
        if (traversalFilter(this, node) === NodeFilter.FILTER_ACCEPT) break;
      }
      state.reference = node;
      state.before = before;
      return node;
    }
    nextNode() { return this._traverse(true); }
    previousNode() { return this._traverse(false); }
    // Long obsolete and specified to do nothing.
    detach() {}
  }

  // "NodeIterator pre-removing steps": a reference node about to leave moves
  // to the nearest node that stays.
  function iteratorsBeforeRemoval(removed) {
    for (const ref of liveIterators) {
      const iterator = ref.deref();
      if (!iterator) { liveIterators.delete(ref); continue; }
      const state = iterator[TRAVERSAL];
      if (removed === state.root || !isInclusiveAncestor(removed, state.reference)) continue;
      if (state.before) {
        let next = null;
        for (let at = removed; at && at !== state.root; at = at.parentNode) {
          if (at.nextSibling) { next = at.nextSibling; break; }
        }
        if (next && isInclusiveAncestor(state.root, next)) {
          state.reference = next;
          continue;
        }
        state.before = false;
      }
      let previous = removed.previousSibling;
      if (previous === null) state.reference = removed.parentNode;
      else {
        while (previous.lastChild) previous = previous.lastChild;
        state.reference = previous;
      }
    }
  }

  function following(node, root) {
    if (node.firstChild) return node.firstChild;
    for (let current = node; current && current !== root; current = current.parentNode) {
      if (current.nextSibling) return current.nextSibling;
    }
    return null;
  }

  // The node before this one in tree order, within `root` — which includes the
  // root itself.
  function preceding(node, root) {
    if (node === root) return null;
    let previous = node.previousSibling;
    if (!previous) return node.parentNode;
    while (previous.lastChild) previous = previous.lastChild;
    return previous;
  }

  class TreeWalker {
    constructor(root, whatToShow, filter, brand) {
      if (brand !== TRAVERSAL) throw new TypeError("Illegal constructor");
      this[TRAVERSAL] = { ...traversalState(root, whatToShow, filter), current: root };
    }
    get root() { return this[TRAVERSAL].root; }
    get whatToShow() { return this[TRAVERSAL].whatToShow; }
    get filter() { return this[TRAVERSAL].filter; }
    get currentNode() { return this[TRAVERSAL].current; }
    set currentNode(node) {
      if (!(node instanceof Node)) throw new TypeError("currentNode must be a Node");
      this[TRAVERSAL].current = node;
    }
    _accept(node) {
      this[TRAVERSAL].current = node;
      return node;
    }
    parentNode() {
      const { root } = this[TRAVERSAL];
      let node = this[TRAVERSAL].current;
      while (node && node !== root) {
        node = node.parentNode;
        if (node && traversalFilter(this, node) === NodeFilter.FILTER_ACCEPT) return this._accept(node);
      }
      return null;
    }
    _children(first) {
      const { root } = this[TRAVERSAL];
      const current = this[TRAVERSAL].current;
      let node = first ? current.firstChild : current.lastChild;
      while (node) {
        const result = traversalFilter(this, node);
        if (result === NodeFilter.FILTER_ACCEPT) return this._accept(node);
        if (result === NodeFilter.FILTER_SKIP) {
          const child = first ? node.firstChild : node.lastChild;
          if (child) { node = child; continue; }
        }
        for (;;) {
          const sibling = first ? node.nextSibling : node.previousSibling;
          if (sibling) { node = sibling; break; }
          const parent = node.parentNode;
          if (parent === null || parent === root || parent === current) return null;
          node = parent;
        }
      }
      return null;
    }
    firstChild() { return this._children(true); }
    lastChild() { return this._children(false); }
    _siblings(next) {
      const { root } = this[TRAVERSAL];
      let node = this[TRAVERSAL].current;
      if (node === root) return null;
      for (;;) {
        let sibling = next ? node.nextSibling : node.previousSibling;
        while (sibling) {
          node = sibling;
          const result = traversalFilter(this, node);
          if (result === NodeFilter.FILTER_ACCEPT) return this._accept(node);
          sibling = next ? node.firstChild : node.lastChild;
          if (result === NodeFilter.FILTER_REJECT || sibling === null) sibling = next ? node.nextSibling : node.previousSibling;
        }
        node = node.parentNode;
        if (node === null || node === root) return null;
        if (traversalFilter(this, node) === NodeFilter.FILTER_ACCEPT) return null;
      }
    }
    nextSibling() { return this._siblings(true); }
    previousSibling() { return this._siblings(false); }
    previousNode() {
      const { root } = this[TRAVERSAL];
      let node = this[TRAVERSAL].current;
      while (node !== root) {
        let sibling = node.previousSibling;
        while (sibling) {
          node = sibling;
          let result = traversalFilter(this, node);
          while (result !== NodeFilter.FILTER_REJECT && node.hasChildNodes()) {
            node = node.lastChild;
            result = traversalFilter(this, node);
          }
          if (result === NodeFilter.FILTER_ACCEPT) return this._accept(node);
          sibling = node.previousSibling;
        }
        if (node === root || node.parentNode === null) return null;
        node = node.parentNode;
        if (traversalFilter(this, node) === NodeFilter.FILTER_ACCEPT) return this._accept(node);
      }
      return null;
    }
    nextNode() {
      const { root } = this[TRAVERSAL];
      let node = this[TRAVERSAL].current;
      let result = NodeFilter.FILTER_ACCEPT;
      for (;;) {
        while (result !== NodeFilter.FILTER_REJECT && node.hasChildNodes()) {
          node = node.firstChild;
          result = traversalFilter(this, node);
          if (result === NodeFilter.FILTER_ACCEPT) return this._accept(node);
        }
        let sibling = null;
        for (let temporary = node; temporary; temporary = temporary.parentNode) {
          if (temporary === root) return null;
          sibling = temporary.nextSibling;
          if (sibling) break;
        }
        // Outside the root with nowhere left to go: the walk is over.
        if (sibling === null) return null;
        node = sibling;
        result = traversalFilter(this, node);
        if (result === NodeFilter.FILTER_ACCEPT) return this._accept(node);
      }
    }
  }

  const ELEMENT_CLASSES = {
    button: HTMLButtonElement,
    a: HTMLAnchorElement,
    canvas: HTMLCanvasElement,
    dialog: HTMLDialogElement,
    div: HTMLDivElement,
    form: HTMLFormElement,
    input: HTMLInputElement,
    label: HTMLLabelElement,
    option: HTMLOptionElement,
    optgroup: HTMLOptGroupElement,
    progress: HTMLProgressElement,
    select: HTMLSelectElement,
    slot: HTMLSlotElement,
    textarea: HTMLTextAreaElement,
    template: HTMLTemplateElement,
    style: HTMLStyleElement,
    table: HTMLTableElement,
    thead: HTMLTableSectionElement,
    tbody: HTMLTableSectionElement,
    tfoot: HTMLTableSectionElement,
    tr: HTMLTableRowElement,
    td: HTMLTableCellElement,
    th: HTMLTableCellElement,
    caption: HTMLTableCaptionElement,
    col: HTMLTableColElement,
    colgroup: HTMLTableColElement,
    fieldset: HTMLFieldSetElement,
  };

  // The rest of the HTML interfaces, as Chrome answers them. `<script>` is an
  // `HTMLScriptElement`, `<h1>` an `HTMLHeadingElement`, `<ins>` and `<del>`
  // both `HTMLModElement` — a test that branches on the interface, or logs one,
  // reads the difference. Generated from the name map rather than declared one
  // by one, like the SVG table, because nothing about them differs but the name.
  //
  // The families above are absent here: they carry behaviour, and this adds only
  // identity.
  class HTMLMediaElement extends HTMLElement {}
  // Not an HTML element at all: a name the language does not have. `<my-thing>`
  // is an `HTMLElement` because it could still be defined; `<nonsense>` cannot.
  class HTMLUnknownElement extends HTMLElement {}

  // Seeded with the interfaces that already exist, so a name they own keeps the
  // class that carries its behaviour: generating a second, empty
  // `HTMLAnchorElement` would take `href` and `tabIndex` away from `<a>`.
  const HTML_INTERFACES = {
    HTMLMediaElement, HTMLUnknownElement, HTMLAnchorElement, HTMLButtonElement, HTMLCanvasElement,
    HTMLDialogElement, HTMLDetailsElement, HTMLDivElement, HTMLFormElement, HTMLInputElement, HTMLLabelElement,
    HTMLOptionElement, HTMLOptGroupElement, HTMLProgressElement, HTMLSelectElement, HTMLSlotElement,
    HTMLTextAreaElement, HTMLTemplateElement, HTMLStyleElement, HTMLTableElement,
    HTMLTableSectionElement, HTMLTableRowElement, HTMLTableCellElement, HTMLTableCaptionElement,
    HTMLTableColElement, HTMLFieldSetElement,
  };
  for (const [base, table] of [
    [HTMLMediaElement, { audio: "HTMLAudioElement", video: "HTMLVideoElement" }],
    [HTMLElement, {
      a: "HTMLAnchorElement", area: "HTMLAreaElement", base: "HTMLBaseElement", body: "HTMLBodyElement",
      br: "HTMLBRElement", data: "HTMLDataElement", datalist: "HTMLDataListElement",
      del: "HTMLModElement", details: "HTMLDetailsElement", dl: "HTMLDListElement",
      embed: "HTMLEmbedElement", h1: "HTMLHeadingElement", head: "HTMLHeadElement",
      hr: "HTMLHRElement", html: "HTMLHtmlElement", iframe: "HTMLIFrameElement",
      img: "HTMLImageElement", legend: "HTMLLegendElement", li: "HTMLLIElement",
      link: "HTMLLinkElement", map: "HTMLMapElement", menu: "HTMLMenuElement",
      meta: "HTMLMetaElement", meter: "HTMLMeterElement", object: "HTMLObjectElement",
      ol: "HTMLOListElement", output: "HTMLOutputElement", p: "HTMLParagraphElement",
      picture: "HTMLPictureElement", pre: "HTMLPreElement", q: "HTMLQuoteElement",
      script: "HTMLScriptElement", source: "HTMLSourceElement", span: "HTMLSpanElement",
      time: "HTMLTimeElement", title: "HTMLTitleElement", track: "HTMLTrackElement",
      ul: "HTMLUListElement",
    }],
  ]) {
    for (const [element, name] of Object.entries(table)) {
      // The computed key names the class, so `constructor.name` and the
      // `Symbol.toStringTag` taken from it read as the interface.
      HTML_INTERFACES[name] ??= { [name]: class extends base {} }[name];
      ELEMENT_CLASSES[element] ??= HTML_INTERFACES[name];
    }
  }
  // The names that share an interface with one above.
  for (const [element, name] of Object.entries({
    h2: "HTMLHeadingElement", h3: "HTMLHeadingElement", h4: "HTMLHeadingElement",
    h5: "HTMLHeadingElement", h6: "HTMLHeadingElement", ins: "HTMLModElement",
    blockquote: "HTMLQuoteElement",
  })) ELEMENT_CLASSES[element] ??= HTML_INTERFACES[name];

  defineIdl(HTML_INTERFACES.HTMLAreaElement.prototype, { ...hyperlinkUtils(), referrerPolicy: reflectReferrerPolicy() });
  installReflectors(HTML_INTERFACES.HTMLAreaElement, { alt: "alt", coords: "coords", shape: "shape", target: "target", download: "download", ping: "ping", rel: "rel" });

  // Activation behaviour for the elements whose interfaces are generated.
  HTML_INTERFACES.HTMLAreaElement.prototype._esdevActivation = function () { return hyperlinkActivation(this); };
  // A `<details>`'s summary — its first `<summary>` child — toggles it.
  HTMLElement.prototype._esdevActivation = function () {
    if (this.localName !== "summary" || this.namespaceURI !== HTML_NAMESPACE) return null;
    const details = this.parentElement;
    if (!(details instanceof HTMLDetailsElement)) return null;
    if (Array.from(details.children).find((child) => child.localName === "summary") !== this) return null;
    return { activate() { details.open = !details.open; } };
  };

  // The other token lists, each [SameObject] and [PutForwards=value], with the
  // supported tokens Chrome reports.
  const LINK_TYPES = new Set(["noopener", "noreferrer", "opener"]);
  const LINK_RELATIONS = new Set(["alternate", "canonical", "dns-prefetch", "icon", "manifest", "modulepreload", "next",
    "preconnect", "prefetch", "preload", "prerender", "stylesheet", "apple-touch-icon", "apple-touch-icon-precomposed",
    "compression-dictionary"]);
  const SANDBOX_FLAGS = new Set(["allow-downloads", "allow-forms", "allow-modals", "allow-orientation-lock",
    "allow-pointer-lock", "allow-popups", "allow-popups-to-escape-sandbox", "allow-presentation", "allow-same-origin",
    "allow-scripts", "allow-storage-access-by-user-activation", "allow-top-navigation",
    "allow-top-navigation-by-user-activation"]);
  const tokenLists = new WeakMap();
  function defineTokenList(Interface, property, attribute, supported) {
    Object.defineProperty(Interface.prototype, property, {
      get() {
        let lists = tokenLists.get(this);
        if (!lists) tokenLists.set(this, lists = {});
        return lists[property] ??= new DOMTokenList(this, attribute, supported);
      },
      set(value) { this[property].value = value; },
      enumerable: true,
      configurable: true,
    });
  }
  for (const name of ["HTMLAnchorElement", "HTMLAreaElement", "HTMLFormElement"]) defineTokenList(HTML_INTERFACES[name], "relList", "rel", LINK_TYPES);
  defineTokenList(SVG_INTERFACES.SVGAElement, "relList", "rel", LINK_TYPES);
  defineTokenList(HTML_INTERFACES.HTMLLinkElement, "relList", "rel", LINK_RELATIONS);
  defineTokenList(HTML_INTERFACES.HTMLLinkElement, "sizes", "sizes", null);
  defineTokenList(HTML_INTERFACES.HTMLOutputElement, "htmlFor", "for", null);
  installReflectors(HTML_INTERFACES.HTMLOutputElement, { name: "name" });
  installReflectors(HTMLStyleElement, { media: "media" });
  installReflectors(HTML_INTERFACES.HTMLLinkElement, { media: "media", rel: "rel", type: "type", hreflang: "hreflang" });
  defineIdl(HTML_INTERFACES.HTMLLinkElement.prototype, { href: reflectUrl("href") });
  defineIdl(HTML_INTERFACES.HTMLOutputElement.prototype, { type: { get() { return "output"; } } });
  defineTokenList(HTML_INTERFACES.HTMLIFrameElement, "sandbox", "sandbox", SANDBOX_FLAGS);

  // A valid custom element name, which is the only kind of element that can be
  // undefined: everything else is defined by being built in. HTML's rule since
  // it followed the DOM's relaxed names: a valid element local name that starts
  // with a lowercase ASCII letter, has no uppercase ASCII letter and a hyphen,
  // and is not one of the names SVG and MathML already took.
  const RESERVED_CUSTOM_NAMES = new Set(["annotation-xml", "color-profile", "font-face", "font-face-src",
    "font-face-uri", "font-face-format", "font-face-name", "missing-glyph"]);
  function isValidCustomElementName(name) {
    return /^[a-z]/.test(name) && !/[A-Z]/.test(name) && name.includes("-")
      && isValidElementLocalName(name) && !RESERVED_CUSTOM_NAMES.has(name);
  }

  // Which class an HTML name makes. A name the language has gets its interface;
  // a hyphenated one gets `HTMLElement`, because it could still be defined; any
  // other name gets `HTMLUnknownElement`, as in a browser.
  function elementClass(name) {
    const found = ELEMENT_CLASSES[name];
    if (found !== undefined) return found;
    if (isValidCustomElementName(name) || HTML_ELEMENT_NAMES.has(name)) return HTMLElement;
    return HTML_INTERFACES.HTMLUnknownElement;
  }

  function hasFailedUpgrade(element) {
    return slots(element).customFailed === true;
  }

  // The "is" value: what a customized built-in was *created* as. It is not the
  // `is` attribute — setting that attribute later customizes nothing, in a
  // browser or here — but the serializer prints it when no attribute carries
  // it, which is how a browser round-trips one.
  function withIsValue(element, options) {
    const value = options === null || options === undefined ? undefined : options.is;
    if (value !== undefined) slots(element).isValue = String(value);
    return element;
  }

  function isKnownHtmlElement(name) {
    return HTML_ELEMENT_NAMES.has(String(name).toLowerCase());
  }

  function isValueOf(element) {
    return slots(element).isValue ?? null;
  }

  // "Adopt": the node and its descendants take the new document — and HTML's
  // template adopting steps run with them, so a template's content follows into
  // the new document's template contents owner rather than staying behind in the
  // old one's. The content is not a descendant in the node tree, which is why it
  // needs saying.
  function adoptInto(document, node) {
    descendants(node, (item) => {
      slots(item).ownerDocument = document;
      const content = item[TEMPLATE_CONTENT];
      if (content === undefined) return;
      const owner = templateContentsOwner(document);
      slots(content).ownerDocument = owner;
      for (const child of Array.from(content._esdevChildren())) adoptInto(owner, child);
    });
  }

  function setCustomLookup(lookup) {
    customLookup = lookup;
  }

  function isDefined(element) {
    // A customized built-in is undefined until it upgrades, exactly like an
    // autonomous one: `<button is="my-button">` is not `:defined` while
    // `my-button` is not.
    if (element.namespaceURI === HTML_NAMESPACE && isValueOf(element) !== null) {
      return slots(element).customDefined === true;
    }
    if (element.namespaceURI !== HTML_NAMESPACE || !isValidCustomElementName(element.localName)) return true;
    if (element.getRootNode()?.[INERT]) return false;
    if (slots(element).customFailed) return false;
    return slots(element).customDefined === true;
  }

  function upgradeCustom(element, constructor) {
    if (Object.getPrototypeOf(element) === constructor.prototype) return element;
    if (!(constructor.prototype instanceof HTMLElement)) throw new TypeError("Custom element constructors must extend HTMLElement");
    Object.setPrototypeOf(element, constructor.prototype);
    // "Precustomized" while the constructor runs: it is not `:defined` yet, but
    // it may attach internals — that is what a constructor does first.
    slots(element).customPrecustomized = true;
    customConstruction.push({ element, name: element.localName, document: element.ownerDocument });
    try {
      const constructed = new constructor();
      if (constructed !== element) throw new TypeError("Custom element constructor returned a different object");
    } catch (error) {
      // "Failed", which is neither custom nor uncustomized: the element is not
      // `:defined`, and nothing tries to upgrade it again.
      slots(element).customFailed = true;
      throw error;
    } finally {
      customConstruction.pop();
    }
    slots(element).customDefined = true;
    return element;
  }

  // "The list of elements with qualified name": in an HTML document an HTML
  // element matches the name lowercased and anything else matches it exactly,
  // and it is the *qualified* name that matches, so `a:b` finds `<a:b>`.
  function elementsByQualifiedName(root, name) {
    return new HTMLCollection(root, (from) => {
      if (name === "*") return collect(from, () => true);
      const html = isHTMLDocument(from.ownerDocument ?? from);
      const lower = asciiLowercase(name);
      return collect(from, (element) => {
        const qualifiedName = element.prefix === null ? element.localName : `${element.prefix}:${element.localName}`;
        return html && element.namespaceURI === HTML_NAMESPACE ? qualifiedName === lower : qualifiedName === name;
      });
    });
  }
  function elementsByNamespace(root, namespace, localName) {
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    localName = String(localName);
    return new HTMLCollection(root, (from) => collect(from, (element) =>
      (namespace === "*" || element.namespaceURI === namespace) && (localName === "*" || element.localName === localName)));
  }

  function collect(root, predicate) {
    const result = [];
    for (const child of root._esdevChildren()) {
      if (child instanceof Element) {
        if (predicate(child)) result.push(child);
        result.push(...collect(child, predicate));
      }
    }
    return result;
  }

  return { Node, HTMLFormControlsCollection, HTMLOptionsCollection, RadioNodeList, isValidCustomElementName, setAttributeReaction, staticNodeList, HTMLDocument, XMLDocument, isHTMLDocument, isValueOf, isKnownHtmlElement, ...HTML_INTERFACES, ...SVG_INTERFACES, NodeList, HTMLCollection, DOMTokenList, NodeFilter, TreeWalker, NodeIterator, Document, DocumentFragment, ShadowRoot, Element, HTMLElement, HTMLTemplateElement, HTMLSlotElement, MathMLElement, HTMLInputElement, HTMLButtonElement, HTMLDialogElement, HTMLDivElement, HTMLCanvasElement, HTMLAnchorElement, HTMLProgressElement, HTMLStyleElement, HTMLTableElement, HTMLTableSectionElement, HTMLTableRowElement, HTMLTableCellElement, HTMLTableCaptionElement, HTMLTableColElement, HTMLFormElement, HTMLLabelElement, HTMLFieldSetElement, HTMLOptGroupElement, HTMLOptionElement, HTMLSelectElement, HTMLTextAreaElement, CharacterData, Text, CDATASection, Comment, ProcessingInstruction, DocumentType, DOMImplementation, DOMStringMap, Attr, NamedNodeMap, ValidityState, ElementInternals, CustomStateSet, DOMRect, DOMRectReadOnly, VOID, HTML_NAMESPACE, SVG_NAMESPACE, MATHML_NAMESPACE, ownAttributes, setCurrentDocument, setCustomLookup, hasFailedUpgrade, isDefined, isDisabled, controlStates: customStates, customStates, controlValidity, formSubmissionValue, upgradeCustom };
}
