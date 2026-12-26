# syntax=docker/dockerfile:1
#
# Barebones generic container: Node builds the Vite/React app, and
# the final stage is a pure scratch export stage whose filesystem is
# exactly Vite's dist/ tree, the tree docker-embed embeds via
# `docker build --output type=local,dest=.docker-embed/dist`.
FROM node:22-alpine AS build
WORKDIR /app

# Dependencies first, so this layer is cached until the lockfile changes.
COPY package.json package-lock.json ./
RUN npm ci

COPY . .
RUN npm run build

# scratch = empty base image. Only what is copied in exists here,
# and only this stage is exported by the docker-embed macro.
FROM scratch AS export

# /app/dist is vite's build output, the tree the macro embeds.
COPY --from=build /app/dist/ /
