import { createServer } from "node:http";

const page = `<!doctype html><html><head><title>Local media test</title></head><body><video preload="none"><source src="/media/sample.mp4" type="video/mp4"></video></body></html>`;
createServer((request, response) => {
  if (request.url === "/media/sample.mp4") {
    response.writeHead(200, { "content-type": "video/mp4", "content-length": "2048" });
    response.end();
    return;
  }
  response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
  response.end(page);
}).listen(4179, "127.0.0.1");
