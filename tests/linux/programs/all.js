// What Node programs ask of the system: files, children, sockets, worker
// threads, timers, a watched folder. Run by run.sh, in its folder.
const assert = require('assert'), cp = require('child_process'), crypto = require('crypto');
const { once } = require('events'), fs = require('fs'), net = require('net');
const { Worker } = require('worker_threads');

(async () => {
  fs.writeFileSync('n1', 'x'.repeat(1000));
  fs.copyFileSync('n1', 'n2');
  await fs.promises.appendFile('n1', 'yy');
  assert.deepEqual([fs.statSync('n2').size, (await fs.promises.readFile('n1')).length], [1000, 1002]);
  assert.equal(cp.execSync('echo sync').toString(), 'sync\n');
  const child = cp.spawn('sh', ['-c', 'cat; exit 2'], { stdio: ['pipe', 'inherit', 'inherit'] });
  child.stdin.end('through a pipe\n');
  assert.deepEqual(await once(child, 'exit'), [2, null]);

  const server = net.createServer(c => c.pipe(c)).listen(0, '127.0.0.1');
  await once(server, 'listening');
  const c = net.connect(server.address().port, '127.0.0.1', () => c.write('echo'));
  assert.equal((await once(c, 'data'))[0].toString(), 'echo');
  c.end();
  server.close();

  const w = new Worker('require("worker_threads").parentPort.postMessage(7)', { eval: true });
  assert.equal((await once(w, 'message'))[0], 7);
  assert.equal(crypto.createHash('sha256').update('a').digest('hex').slice(0, 8), 'ca978112');
  fs.mkdirSync('nd/a/b', { recursive: true });
  const watch = fs.watch('nd'), seen = once(watch, 'change');
  fs.writeFileSync('nd/new', '');
  assert.equal((await seen)[1], 'new');
  watch.close();
  fs.rmSync('nd', { recursive: true });
  await new Promise(r => setTimeout(r, 50));
  console.log('node', process.version);
})().catch(e => { console.log(e); process.exit(1); });
