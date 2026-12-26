// Loaded into the Node server that is compared with: Amazon's library asks its
// servers directly, whatever proxy is set. Here it finds the made-up ones.
import http from "node:http";
import https from "node:https";
import tls from "node:tls";

const { createConnection } = https.Agent.prototype;
https.Agent.prototype.createConnection = function (options, done) {
  if (!/\.(amazonaws\.com(\.cn)?|aws\.amazon\.com)$/.test(options.host || "")) return createConnection.call(this, options, done);
  const proxy = new URL(process.env.HTTPS_PROXY);
  const ask = http.request({ host: proxy.hostname, port: proxy.port, method: "CONNECT", path: `${options.host}:${options.port || 443}`, agent: false });
  ask.on("connect", (res, socket) => (res.statusCode === 200 ? done(null, tls.connect({ ...options, socket, servername: options.servername || options.host })) : (socket.destroy(), done(new Error(`no way to ${options.host}`)))));
  ask.on("error", done).end();
};
