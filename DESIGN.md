---
name: Meteg
colors:
  surface: "#FFFFFF"
  canvas: "#F4F6F9"
  selected: "#E8EFFC"
  ink: "#172330"
  muted: "#465569"
  control: "#6B788B"
  action: "#184EB2"
  stream: "#006961"
  warning: "#8A4804"
  danger: "#B02335"
  pass: "#24673D"
  surface-dark: "#151B23"
  canvas-dark: "#0D131A"
  selected-dark: "#1F3046"
  ink-dark: "#E7EDF5"
  muted-dark: "#BAC6D6"
  control-dark: "#889BB4"
  action-dark: "#91BEFF"
  stream-dark: "#55DBCB"
  warning-dark: "#FFC174"
  danger-dark: "#FF929D"
  pass-dark: "#81DDA3"
---

# Meteg 디자인 시스템

## Overview

Tauri와 브라우저에서 전체 모델 전송·대기 수를 먼저 읽고 선택한 실행에서 병목을 찾는다.

## Colors

OS의 어두운 모드에는 `-dark`를 쓴다. 열린 응답은 청록, 대기는 황토, 실패는 빨강, 통과는 녹색이다. 기호와 문구를 함께 쓴다.

## Typography

한글은 시스템 산세리프, 숫자는 `tabular-nums`, 로그는 고정폭이다. 수치·제목·본문·표·보조는 28·20·15·14·13px 기준으로 `rem`을 쓴다.

## Layout

4px 단위, 행 40px, 패널 여백 16px. 좁은 창은 상세를 따로 연다.

## Components

모델 전송 16칸은 네 칸씩 묶는다. 열린 응답·기타 전송·기타 점유·빈자리를 채움·사선·점·윤곽으로 구분한다. 미관측 값은 `—`로 쓴다. 선택 행은 왼쪽 표식, 초점은 2px 외곽선으로 표시한다.

[제품](PRODUCT.md) · [상세 규칙과 접근성](docs/design/2026-12-27-ui-ux-design-v0.0.1.md#8-시각-규칙과-접근성)
