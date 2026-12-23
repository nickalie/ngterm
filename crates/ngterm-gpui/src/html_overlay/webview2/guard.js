(() => {
  const call = Function.prototype.call;
  const bound = (fn) => call.bind(fn);
  const inputType = bound(Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'type').get);
  const composedPath = bound(Event.prototype.composedPath);
  const preventDefault = bound(Event.prototype.preventDefault);
  const stopImmediatePropagation = bound(Event.prototype.stopImmediatePropagation);
  const listen = bound(EventTarget.prototype.addEventListener);
  const eventType = bound(Object.getOwnPropertyDescriptor(Event.prototype, 'type').get);
  const define = Object.defineProperty;
  const {apply} = Reflect;
  const isFile = (target) => {
    try { return inputType(target) === 'file'; } catch (error) { return false; }
  };
  const guardClick = (event) => {
    const path = composedPath(event);
    for (let index = 0; index < path.length; index += 1) {
      if (isFile(path[index])) { preventDefault(event); return; }
    }
  };
  const refuse = () => new DOMException('file choosers are not available', 'NotAllowedError');
  const method = (prototype, name, guarded) => {
    const original = prototype[name];
    if (!original) return;
    const run = bound(original);
    define(prototype, name, {value: {[name](...rest) { return guarded(this, run, rest, original); }}[name],
      writable: true, enumerable: true, configurable: true});
  };
  method(HTMLElement.prototype, 'click', (target, run) => { if (!isFile(target)) run(target); });
  method(EventTarget.prototype, 'dispatchEvent', (target, run, rest) => {
    let click = false;
    try { click = eventType(rest[0]) === 'click'; } catch (error) {}
    if (click && isFile(target)) return false;
    return rest.length === 0 ? run(target) : run(target, rest[0]);
  });
  method(Element.prototype, 'attachShadow', (target, run, rest) => {
    const root = rest.length === 0 ? run(target) : run(target, rest[0]);
    listen(root, 'click', guardClick, true);
    return root;
  });
  method(HTMLInputElement.prototype, 'showPicker', (target, run) => {
    if (isFile(target)) throw refuse();
    return run(target);
  });
  for (const name of ['showOpenFilePicker', 'showSaveFilePicker', 'showDirectoryPicker']) {
    try { delete window[name]; } catch (error) {}
    try { define(window, name, {value: undefined, configurable: false}); } catch (error) {}
  }
  const clipboardData = bound(Object.getOwnPropertyDescriptor(ClipboardEvent.prototype, 'clipboardData').get);
  const files = bound(Object.getOwnPropertyDescriptor(DataTransfer.prototype, 'files').get);
  const types = bound(Object.getOwnPropertyDescriptor(DataTransfer.prototype, 'types').get);
  const count = bound(Object.getOwnPropertyDescriptor(FileList.prototype, 'length').get);
  const fileAt = bound(FileList.prototype.item);
  const fileName = bound(Object.getOwnPropertyDescriptor(File.prototype, 'name').get);
  const textOf = bound(DataTransfer.prototype.getData);
  // Chromium names each copied bitmap image.png, WebKit by its type
  const copiedImages = {__proto__: null, 'image.png': true, 'image.jpeg': true, 'image.gif': true, 'image.svg': true};
  let report = null;
  let menuPaste = false;
  const guardPaste = (event) => {
    const host = event.isTrusted ? report : null;
    let carries = false;
    let unseen = false;
    let imageBesideText = false;
    try {
      const data = clipboardData(event);
      const pasted = files(data);
      carries = count(pasted) > 0;
      // a plain-text paste hides the clipboard's files
      unseen = host !== null && types(data).length === 0;
      imageBesideText = count(pasted) === 1 && copiedImages[fileName(fileAt(pasted, 0))] === true && textOf(data, 'text/plain') !== '';
    } catch (error) {}
    if (!carries && !unseen) return;
    if (!imageBesideText) preventDefault(event);
    stopImmediatePropagation(event);
    if (host) host();
  };
  const watch = () => {
    listen(window, 'click', guardClick, true);
    listen(window, 'paste', guardPaste, true);
    if (menuPaste) listen(window, 'beforepaste', preventDefault, true);
  };
  watch();
  // document.open(), also the one a late write() implies, removes the window's listeners
  for (const name of ['open', 'write', 'writeln']) {
    method(Document.prototype, name, (target, run, rest, original) => {
      try { return apply(original, target, rest); } finally { watch(); }
    });
  }
  return (hear, menu) => { report = hear; menuPaste = menu; watch(); };
})();
