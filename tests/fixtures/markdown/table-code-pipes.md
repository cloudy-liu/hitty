# Touch event trace

The same event appears in `service report type: down|I42` and `client dispatch|I42`.

| 相对时间（s） | 切片 ID | 进程 / 线程 | trace tag（节选） |
| ---: | ---: | :--- | :--- |
| 2.333509844 | 51738 | input / 2872 | `H:trace type:3, msg:Epoll_event_input, event type is: EPOLL_EVENT_INPUT|I42` |
| 2.334211250 | 51768 | input / 865 | `H:OnTouchEvent` (cookie=123) |
| 2.334215312 | 51770 | input / 2872 | `H:service report touchId:123, type: down|I42` |
| 2.335081406 | 51830 | notes / 30394 | `H:client dispatch touchId:123|I42` |
| 2.336578906 | 51963 | notes / 30394 | `H:DispatchTouchEvent type=0|M0539` |
| 2.340543437 | 52184 | notes / 30394 | `H:register listener\|I31` (escaped) |
| 2.342330469 | 52270 | notes / 30394 | `H:SetTouchEvent, touchType:2|M0538` after `DispatchTouchEvent` |
