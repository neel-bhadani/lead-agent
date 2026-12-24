# The whole app in one small image: the program, the built React pages and the
# certificates that it needs to reach the AI over https. No settings and no keys are in it.

# 1. The React pages
FROM node:24-trixie-slim AS pages
WORKDIR /build/frontend
# First only the list of packages, so they are downloaded again only if it changes.
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY frontend/ ./
RUN npm run build

# 2. The program
FROM rust:1.100-slim-trixie AS program
WORKDIR /build
ENV CARGO_PROFILE_RELEASE_STRIP=symbols
# First an empty program with the same packages. This slow step is only repeated if
# Cargo.toml or Cargo.lock changes.
COPY Cargo.toml Cargo.lock build.rs ./
RUN mkdir src migrations \
    && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -r src
COPY ai-prices.json ./
COPY migrations ./migrations
COPY static ./static
COPY templates ./templates
# The pages made by Rust use these files of the React pages too.
COPY frontend/src/theme ./frontend/src/theme
COPY frontend/src/ui/ui.css ./frontend/src/ui/
COPY frontend/src/dashboard/dashboard.css ./frontend/src/dashboard/
COPY src ./src
# Cargo looks at the dates of files, and ours can be older than the empty program.
RUN touch src/main.rs build.rs && cargo build --release --locked

# 3. What runs online
FROM debian:13-slim
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir /data
# The program reads frontend/dist from here.
WORKDIR /app
COPY --from=program /build/target/release/lead-agent /usr/local/bin/lead-agent
COPY --from=pages /build/frontend/dist ./frontend/dist
# Three slashes: sqlite:// and then the full path. Railway puts the volume at /data.
ENV DATABASE_URL=sqlite:///data/lead-agent.db
# It runs as root on purpose. Railway mounts the volume as root, so another user could not
# write the database.
USER root
# Without a shell in between, so the program itself gets the stop signal (SIGTERM).
CMD ["lead-agent", "web"]
