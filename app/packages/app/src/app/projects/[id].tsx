import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { ProjectHomeScreen } from "@/screens/lazy-screens";

export default function ProjectHomeRoute() {
  return (
    <HostRouteBootstrapBoundary>
      <ProjectHomeScreen />
    </HostRouteBootstrapBoundary>
  );
}
