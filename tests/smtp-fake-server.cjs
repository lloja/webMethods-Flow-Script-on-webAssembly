// Fake SMTP server for tests/smtp-client-test.cjs: node tests/smtp-fake-server.cjs <port>
// It prints "ready" once it listens, then one JSON line per finished connection:
//   {helo, from, accepted, refused, commands, data}
// where `data` is the message with dot stuffing removed, or null when DATA never happened.
// Behaviour switches: a recipient containing "reject" gets 550, a sender containing "badfrom" gets
// 553 5.1.3 (the reply Mailpit gave), and the EHLO answer has two lines.
const net = require('node:net');

const port = Number(process.argv[2]);

net
  .createServer((sock) => {
    const log = { helo: null, from: null, accepted: [], refused: [], commands: [], data: null };
    let buffer = '';
    let inData = false;
    const say = (text) => sock.write(text + '\r\n');
    sock.setEncoding('latin1');
    say('220 fake ESMTP');
    sock.on('data', (chunk) => {
      buffer += chunk;
      for (;;) {
        if (inData) {
          // The message ends at a line that holds only a dot.
          const lone = buffer.startsWith('.\r\n');
          const end = buffer.indexOf('\r\n.\r\n');
          if (end < 0 && !lone) return;
          const text = lone ? '' : buffer.slice(0, end + 2);
          buffer = buffer.slice(lone ? 3 : end + 5);
          log.data = text.replace(/(^|\r\n)\.\./g, '$1.');
          inData = false;
          say('250 2.0.0 Ok: queued');
          continue;
        }
        const at = buffer.indexOf('\r\n');
        if (at < 0) return;
        const line = buffer.slice(0, at);
        buffer = buffer.slice(at + 2);
        const verb = line.split(' ')[0].toUpperCase();
        log.commands.push(verb);
        if (verb === 'EHLO') {
          log.helo = line.slice(5);
          say('250-fake greets you');
          say('250 8BITMIME');
        } else if (verb === 'HELO') {
          log.helo = line.slice(5);
          say('250 fake');
        } else if (verb === 'MAIL') {
          log.from = (line.match(/<(.*)>/) || [])[1];
          if (String(log.from).includes('badfrom')) say('553 5.1.3 The address is not a valid RFC 5321 address');
          else say('250 2.1.0 Ok');
        } else if (verb === 'RCPT') {
          const to = (line.match(/<(.*)>/) || [])[1];
          if (String(to).includes('reject')) {
            log.refused.push(to);
            say('550 5.1.1 User unknown');
          } else {
            log.accepted.push(to);
            say('250 2.1.5 Ok');
          }
        } else if (verb === 'DATA') {
          inData = true;
          say('354 End data with <CR><LF>.<CR><LF>');
        } else if (verb === 'RSET') {
          say('250 2.0.0 Ok');
        } else if (verb === 'QUIT') {
          say('221 Bye');
          sock.end();
        } else {
          say('502 5.5.2 Error: command not recognized');
        }
      }
    });
    sock.on('close', () => console.log(JSON.stringify(log)));
    sock.on('error', () => {});
  })
  .listen(port, '127.0.0.1', () => console.log('ready'));
