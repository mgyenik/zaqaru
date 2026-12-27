// The phone's half: greets the app, answers its presses, and has a settings
// page, made as Clay makes one: all in its address.
var bytes = [];
for (var i = 0; i < 1000; i++) bytes.push(i & 255);

function send(message) {
  Pebble.sendAppMessage(message, function () {
    console.log('taken: ' + message.TEXT);
  }, function (event) {
    console.log('refused: ' + message.TEXT + ', ' + JSON.stringify(event));
  });
}

Pebble.addEventListener('ready', function () {
  var runs = Number(localStorage.getItem('runs') || 0) + 1;
  localStorage.setItem('runs', runs);
  console.log('run ' + runs + ' on ' + Pebble.getActiveWatchInfo().platform);
  send({ TEXT: 'hello ' + runs, NUMBER: -7, BYTES: bytes });
  send({ TEXT: 'again ' + runs });
  // The test leaves an address to ask.
  var url = localStorage.getItem('url');
  if (!url) return;
  var request = new XMLHttpRequest();
  request.onload = function () {
    console.log('the web answered ' + request.status + ': ' + JSON.parse(request.responseText).name);
  };
  request.open('GET', url);
  request.send();
});

Pebble.addEventListener('appmessage', function (event) {
  console.log('pressed ' + event.payload.PRESSED + ' at ' + event.payload.TEXT);
});

Pebble.addEventListener('showConfiguration', function () {
  var page = '<title>Settings</title><button onclick="location.href=\'pebblejs://close#\' + ' +
    'encodeURIComponent(JSON.stringify({ greeting: \'été\' }))">Save</button>' +
    '<script>setTimeout(function () { document.querySelector("button").click(); }, 500)</' + 'script>';
  Pebble.openURL('data:text/html;charset=utf-8,' + encodeURIComponent(page));
});

Pebble.addEventListener('webviewclosed', function (event) {
  send({ TEXT: JSON.parse(decodeURIComponent(event.response)).greeting });
});
