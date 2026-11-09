import datetime
import http.server
import json
import ssl

BOOK = "/products/BTC-USDT/book?level=1"


class Book(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != BOOK:
            self.send_error(404)
            return
        now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
        body = json.dumps({"bids": [["99999.99", "1.00000000", 1]], "asks": [["100000.01", "1.00000000", 1]],
                           "sequence": 1, "auction_mode": False, "auction": None, "time": now}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        return


def main():
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("/run/feed/cert.pem", "/run/feed/key.pem")
    server = http.server.ThreadingHTTPServer(("0.0.0.0", 8443), Book)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
