# syntax=docker/dockerfile:1
FROM rust:1.99-slim AS build
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev build-essential \
    libgtk-3-dev libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev libsoup-3.0-dev patchelf \
    && rm -rf /var/lib/apt/lists/*
COPY desktop/src-tauri /app/src-tauri
# tauri::generate_context! requires the configured frontendDist path to exist
RUN mkdir -p /app/src
WORKDIR /app/src-tauri
RUN cargo build --release --example penpot_backend

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=build /app/src-tauri/target/release/examples/penpot_backend /app/penpot_backend
COPY desktop/src-tauri/resources/offline/frontend /app/frontend
ENV PENPOT_BIND=0.0.0.0
ENV PENPOT_PORT=8080
ENV PENPOT_FRONTEND_DIR=/app/frontend
ENV PENPOT_DB_PATH=/data/penpot.db
ENV PENPOT_ASSETS_DIR=/data/assets
EXPOSE 8080
VOLUME ["/data"]
CMD ["/app/penpot_backend"]