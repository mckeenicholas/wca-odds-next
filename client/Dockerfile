FROM oven/bun AS builder
WORKDIR /app

COPY package.json bun.lock .
RUN bun install --frozen-lockfile

COPY . .
ENV VITE_API_URL="https://odds.nmckee.org"
RUN bun run build

FROM nginx:1.31.3-alpine-slim AS runner

COPY --from=builder /app/dist /usr/share/nginx/html

RUN rm /etc/nginx/conf.d/default.conf
COPY nginx.conf /etc/nginx/conf.d/default.conf

EXPOSE 80

CMD ["nginx", "-g", "daemon off;"]

