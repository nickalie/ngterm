(() => {
  const entries = Performance.prototype.getEntriesByType;
  // WebKit has no such entry for a document it loads from text
  Performance.prototype.getEntriesByType = function (type) {
    if (type !== "navigation") return entries.call(this, type);
    return [{ name: location.href, entryType: type, startTime: 0, duration: 0, type: "reload" }];
  };
  Object.defineProperty(PerformanceNavigation.prototype, "type", { configurable: true, enumerable: true, get: () => PerformanceNavigation.TYPE_RELOAD });
})();
