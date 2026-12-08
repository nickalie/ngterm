// ngterm's own fix over upstream's text.js, which runs after it in the same world. WebKit checks each search
// highlight on each line of a painted text node, so a search with thousands of matches over one long text node keeps
// the web process busy for seconds after each change. Each write of a code element's text is split, before text.js
// maps the nodes for its search, into text nodes of at most 64 lines.
(() => {
  const linesPerNode = 64;
  const pieces = (value) => {
    const out = [];
    let from = 0;
    let lines = 0;
    for (let at = value.indexOf('\n'); at >= 0; at = value.indexOf('\n', at + 1)) {
      lines += 1;
      if (lines < linesPerNode) continue;
      out.push(value.slice(from, at + 1));
      from = at + 1;
      lines = 0;
    }
    if (from < value.length) out.push(value.slice(from));
    return out;
  };
  const split = (code) => {
    const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
    const long = [];
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.data.length > linesPerNode) long.push(node);
    }
    for (const node of long) {
      const parts = pieces(node.data);
      if (parts.length > 1) node.replaceWith(...parts);
    }
  };
  const after = (write) => function (...args) {
    const result = write.apply(this, args);
    if (this.localName === 'code') split(this);
    return result;
  };
  const wrapSetter = (proto, name) => {
    const property = Object.getOwnPropertyDescriptor(proto, name);
    Object.defineProperty(proto, name, { ...property, set: after(property.set) });
  };
  wrapSetter(Node.prototype, 'textContent');
  wrapSetter(Element.prototype, 'innerHTML');
  Element.prototype.replaceChildren = after(Element.prototype.replaceChildren);
})();
