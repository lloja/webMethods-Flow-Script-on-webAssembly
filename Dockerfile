# FSL WebAssembly HTTP Server
FROM node:22-alpine

WORKDIR /app

# Copy server, playground, outputs and prebuilt WebAssembly packages
COPY server.cjs http-client.cjs smtp-client.cjs sync-bridge.cjs ftp-client.cjs ldap-client.cjs file-client.cjs rad-loader.cjs caches.json ./
COPY playground/ ./playground/
COPY output/ ./output/
COPY fsl-wasm/pkg/ ./fsl-wasm/pkg/

ENV PORT=3000
EXPOSE 3000

CMD ["node", "server.cjs"]
