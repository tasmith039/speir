FROM rust:1-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
# Compile the dependencies first, so a change to the code doesn't rebuild them.
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -r src
COPY src src
RUN touch src/main.rs && cargo build --release --locked && mkdir /data

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /src/target/release/microsearch /microsearch
COPY --from=build --chown=nonroot:nonroot /data /data
ENV MICROSEARCH_LISTEN=0.0.0.0:9200 MICROSEARCH_DATA=/data
VOLUME /data
EXPOSE 9200
HEALTHCHECK --interval=30s --timeout=3s --start-period=30s CMD ["/microsearch", "health"]
ENTRYPOINT ["/microsearch"]
