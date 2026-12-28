# syntax=docker/dockerfile:1
# Build stage: Node builds the Vite app into /app/dist.
FROM node:22-alpine AS build
WORKDIR /app

# Install dependencies first so this layer caches until the lockfile changes.
COPY package.json package-lock.json ./
RUN npm ci

COPY . .
RUN npm run build

# Export stage: copy the Vite output to /, the root docker-embed exports.
FROM scratch AS export
COPY --from=build /app/dist/ /
