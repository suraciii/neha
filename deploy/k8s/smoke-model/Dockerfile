# syntax=docker/dockerfile:1.7
FROM node:24-bookworm-slim
WORKDIR /app
COPY server.js ./
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["node", "server.js"]
