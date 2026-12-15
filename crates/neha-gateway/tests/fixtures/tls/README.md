# Gateway TLS test fixtures

Test-only certificate material for the cross-pool HTTPS and WebSocket tests in
`tests/it/pools.rs`. Nothing here is used by production code.

- `ca.der` — self-signed test CA trusted by `tls_client_config()`.
- `server.der` — server certificate for `127.0.0.1` and `localhost`, signed by the test CA.
- `server.key.der` — PKCS#8 DER private key matching `server.der`.

Regenerate with OpenSSL (valid for 100 years so the fixtures stay deterministic):

```sh
openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 36500 \
  -subj "/CN=Neha Gateway Test CA" \
  -addext "basicConstraints=critical,CA:TRUE" \
  -addext "keyUsage=critical,keyCertSign,cRLSign"
openssl req -newkey rsa:2048 -nodes -keyout server.key -out server.csr -subj "/CN=localhost"
printf 'basicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1,DNS:localhost\n' > san.cnf
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
  -out server.pem -days 36500 -extfile san.cnf
openssl x509 -in ca.pem -outform DER -out ca.der
openssl x509 -in server.pem -outform DER -out server.der
openssl pkcs8 -topk8 -nocrypt -in server.key -outform DER -out server.key.der
```
