# A restored tab can request a chunk from the previous build. Only routes may fall back to HTML.
location /assets/ {
    try_files $uri =404;
}

location = /index.html {
    add_header Cache-Control "no-cache";
}

location / {
    try_files $uri $uri/ /index.html;
}
