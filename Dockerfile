FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p inventario-server

FROM debian:bookworm-slim
COPY --from=build /src/target/release/inventario-server /usr/local/bin/
# inventario.db se crea en el directorio de trabajo: /data es el volumen
WORKDIR /data
EXPOSE 8080
CMD ["inventario-server"]
