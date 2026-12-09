# python:3.13-slim, multi-arch index digest; the linux/amd64 manifest it selects
# is sha256:e123d49d13f666b842ae2b925bf30703910481c67c89edc0a6b42e09d2b2168d.
FROM python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7

# The page is data only; Python's standard library serves it. The server binds
# [::] with IPV6_V6ONLY, so an IPv4 attempt cannot reach the target.
ENV PYTHONDONTWRITEBYTECODE=1
WORKDIR /srv
COPY server.py /usr/local/bin/server.py
COPY page.html style.css app.js /srv/
EXPOSE 8080
CMD ["python3", "/usr/local/bin/server.py"]
