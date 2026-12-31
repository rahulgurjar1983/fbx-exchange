(function () {
  var line = document.getElementById("status-line");
  function show(text) {
    line.textContent = text;
  }
  Promise.all([fetch("/v1/live"), fetch("/v1/status")].map(function (p) {
    return p.then(function (r) { return r.json(); });
  })).then(function (parts) {
    var live = parts[0].state;
    var status = parts[1].state;
    show("The exchange reports: " + live + " (live), " + status + " (status). Checked " + new Date().toISOString() + ".");
  }).catch(function () {
    show("The status routes did not answer. The pilot may be restarting or down.");
  });
})();
