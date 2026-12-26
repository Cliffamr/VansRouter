// Loaded into the Node process behind the gateway: marks what it answers.
import http from "node:http";

const { emit } = http.Server.prototype;
http.Server.prototype.emit = function (name, ...args) {
  if (name === "request") args[1].setHeader("x-answered-by", "node");
  return emit.call(this, name, ...args);
};
