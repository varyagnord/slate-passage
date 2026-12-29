#!/usr/bin/env bash
# Disposable isolated containers only. Requires ImageMagick, qrencode and uuidgen.
set -euo pipefail
web=${1:?pass the isolated web container}
pg=${2:?pass the isolated database container}
test "$(docker inspect -f '{{.HostConfig.NetworkMode}}' "$pg")" = none
test "$(docker inspect -f '{{.HostConfig.NetworkMode}}' "$web")" = "container:$(docker inspect -f '{{.Id}}' "$pg")"
test "$(docker exec "$web" printenv DATABASE_URL)" = postgres://postgres:fixture@127.0.0.1/postgres
n=$(mktemp -d)
trap 'rm -rf "$n"' EXIT
db(){ docker exec -i "$pg" psql -v ON_ERROR_STOP=1 -XAtq -U postgres "$@"; }
docker exec "$web" mkdir -p /app/storage/public/images
for kind in pass deny qr;do
 id=$(uuidgen)
 case "$kind" in
 pass) magick -background white -fill black -font DejaVu-Sans -pointsize 58 'label:OpenCart Module 4' "$n/$kind.png";;
 deny) magick -background white -fill black -font DejaVu-Sans -pointsize 58 'label:+7 900 000 00 00' "$n/$kind.png";;
 qr) qrencode -s 14 -o "$n/qr.png" "https://example.org/";;
 esac
 docker exec -i "$web" sh -c "cat >/app/storage/public/images/$id.png" <"$n/$kind.png"
 url=/media/images/$id.png
 db <<SQL
 INSERT INTO media_images(id,width,height,frame_count,size_bytes,min_quality,extension) VALUES('$id',640,200,1,10000,1,'png');
 WITH m AS (INSERT INTO homepage_chat_messages(user_id,body,attachment,is_deleted) SELECT id,'$kind','$url',true FROM users WHERE username='alfa_it' RETURNING id)
 INSERT INTO chat_review(msg,reason,kind) SELECT id,'image','image' FROM m;
SQL
 for i in {1..20};do
 verdict=$(db -c "select allowed from chat_image_checks where url='$url'")
 if test -n "$verdict";then break;fi;sleep 1;done
 echo "$kind $verdict"
 if test "$kind" = pass;then test "$verdict" = t;else test "$verdict" = f;fi
done
